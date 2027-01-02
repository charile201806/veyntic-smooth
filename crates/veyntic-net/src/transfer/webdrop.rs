//! 純 Rust Web Drop 跨裝置快傳伺服器（零 Tokio、按需啟停、關閉即釋放 Port）
//! 支援：
//! - 預設 Port 45877（佔用自動退避）與自動偵測首選實體私有區網 IP
//! - 一次性 6 位數隨機配對碼（固定時間比較防時序攻擊、可手動重新產生）
//! - 嚴格限制僅 RFC1918 私有區網 IP 與 Loopback 存取
//! - 單一 IP 60 秒內 10 次失敗速率限制（回傳 429 Too Many Requests）
//! - 本機生成 QR Code 布林點陣（供 `ui-shell` 直接原生渲染）
//! - 電腦推檔／文字至手機（支援 `HEAD` 與 `Range` `206 Partial Content` 斷點續傳）
//! - 手機多檔與文字上傳回收檔資料夾（強制防 Zip-Slip 路徑淨化與同名自動編號）

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use super::qrcode::{encode_qr, QrMatrix};

/// 預設 Web Drop TCP 監聽連接埠
pub const DEFAULT_WEBDROP_PORT: u16 = 45877;
/// 單一 IP 在速率視窗內允許的最大失敗次數
const MAX_FAILED_AUTH_ATTEMPTS: usize = 10;
/// 速率限制滑動視窗（60 秒）
const AUTH_RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
/// 單次上傳檔案上限（4 GiB）
const MAX_UPLOAD_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// 文字上傳上限（2 MiB）
const MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;

/// 電腦推送給手機的待領取項目類型
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WebShareKind {
    File,
    Image,
    Text,
    Url,
}

/// 電腦分享給手機下載／複製的項目
#[derive(Debug, Clone, Serialize)]
pub struct WebShareItem {
    pub id: String,
    pub kind: WebShareKind,
    pub title: String,
    pub file_name: String,
    pub mime_type: String,
    pub size: u64,
    #[serde(skip_serializing)]
    pub file_path: Option<PathBuf>,
    #[serde(skip_serializing)]
    pub memory_bytes: Option<Arc<Vec<u8>>>,
    pub text: String,
}

/// 手機透過 Web Drop 傳送至電腦的收件紀錄
#[derive(Debug, Clone, Serialize)]
pub struct WebDropReceivedEvent {
    pub kind: String,
    pub sender: String,
    pub summary: String,
    pub saved_path: Option<PathBuf>,
    pub text_content: Option<String>,
}

struct WebDropState {
    pairing_code: String,
    device_name: String,
    receive_dir: PathBuf,
    convert_heic_to_jpg: bool,
    auto_classify_by_ext: bool,
    remote_enabled: bool,
    items: Vec<WebShareItem>,
    received: Vec<WebDropReceivedEvent>,
    unseen_received: Vec<WebDropReceivedEvent>,
    failed_auth_by_ip: HashMap<String, Vec<Instant>>,
    next_item_seq: u64,
}

/// 啟動中的 Web Drop 跨裝置快傳服務實例（Drop 或 stop() 時立即釋放執行緒與 Port）
pub struct WebDropServer {
    pub port: u16,
    pub lan_ip: String,
    pub pairing_code: String,
    running: Arc<AtomicBool>,
    state: Arc<Mutex<WebDropState>>,
    handle: Option<JoinHandle<()>>,
}

impl WebDropServer {
    /// 啟動跨裝置快傳（`port` 傳 `45877` 失敗時自動退避鄰近埠；傳 `0` 由系統分配可用埠）
    pub fn start(port: u16, initial_files: Vec<PathBuf>) -> Result<Self, String> {
        let default_dir = default_receive_dir();
        Self::start_with_options(port, super::default_device_name(), default_dir, initial_files)
    }

    /// 完整選項啟動 Web Drop
    pub fn start_with_options(
        preferred_port: u16,
        device_name: String,
        receive_dir: PathBuf,
        initial_files: Vec<PathBuf>,
    ) -> Result<Self, String> {
        let listener = bind_with_fallback(preferred_port)?;
        let actual_port = listener
            .local_addr()
            .map_err(|e| format!("無法取得 Web Drop 監聽位址：{}", e))?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("設定 Web Drop 非阻塞模式失敗：{}", e))?;

        let pairing_code = generate_pairing_code();
        let lan_ip = detect_local_lan_ip().unwrap_or_else(|| "127.0.0.1".to_string());
        let running = Arc::new(AtomicBool::new(true));

        let mut initial_items = Vec::new();
        let mut seq = 1u64;
        for p in initial_files {
            if let Some(item) = build_file_share_item(seq, &p) {
                seq += 1;
                initial_items.push(item);
            }
        }

        let state = Arc::new(Mutex::new(WebDropState {
            pairing_code: pairing_code.clone(),
            device_name: if device_name.trim().is_empty() {
                super::default_device_name()
            } else {
                device_name.trim().to_string()
            },
            receive_dir,
            convert_heic_to_jpg: true,
            auto_classify_by_ext: false,
            remote_enabled: false,
            items: initial_items,
            received: Vec::new(),
            unseen_received: Vec::new(),
            failed_auth_by_ip: HashMap::new(),
            next_item_seq: seq,
        }));

        let r_clone = Arc::clone(&running);
        let s_clone = Arc::clone(&state);

        let handle = thread::spawn(move || {
            const MAX_WEBDROP_CONNS: usize = 16;
            let active_conns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            while r_clone.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, peer_addr)) => {
                        if active_conns.load(Ordering::Relaxed) >= MAX_WEBDROP_CONNS {
                            drop(stream);
                            continue;
                        }
                        active_conns.fetch_add(1, Ordering::Relaxed);
                        let active_guard = Arc::clone(&active_conns);
                        let s_req = Arc::clone(&s_clone);
                        let spawned = thread::Builder::new()
                            .name("webdrop-conn".to_string())
                            .spawn(move || {
                                struct ConnGuard(Arc<std::sync::atomic::AtomicUsize>);
                                impl Drop for ConnGuard {
                                    fn drop(&mut self) {
                                        self.0.fetch_sub(1, Ordering::Relaxed);
                                    }
                                }
                                let _guard = ConnGuard(active_guard);
                                let _ = stream.set_nonblocking(false);
                                let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
                                let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));
                                let _ = handle_client(stream, peer_addr, &s_req);
                            });
                        if spawned.is_err() {
                            active_conns.fetch_sub(1, Ordering::Relaxed);
                        }
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(35));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            port: actual_port,
            lan_ip,
            pairing_code,
            running,
            state,
            handle: Some(handle),
        })
    }

    /// 取得目前分享網址（含 6 位數一次性配對碼）
    pub fn share_url(&self) -> String {
        let code = self
            .state
            .lock()
            .map(|g| g.pairing_code.clone())
            .unwrap_or_else(|_| self.pairing_code.clone());
        format!("http://{}:{}/?code={}", self.lan_ip, self.port, code)
    }

    /// 產生目前分享網址的本機 QR Code 布林點陣
    pub fn qr_matrix(&self) -> Option<QrMatrix> {
        encode_qr(&self.share_url()).ok()
    }

    /// 重新產生 6 位數一次性配對碼，同時清空失敗速率表
    pub fn regenerate_pairing_code(&mut self) -> String {
        let next = generate_pairing_code();
        self.pairing_code = next.clone();
        if let Ok(mut guard) = self.state.lock() {
            guard.pairing_code = next.clone();
            guard.failed_auth_by_ip.clear();
        }
        next
    }

    /// 更新收檔資料夾
    pub fn set_receive_dir(&self, dir: PathBuf) {
        if let Ok(mut guard) = self.state.lock() {
            guard.receive_dir = dir;
        }
    }

    /// 更新 Web Drop 顯示的電腦名稱（留空時自動回復預設電腦名稱）
    pub fn set_device_name(&self, device_name: String) {
        let resolved = if device_name.trim().is_empty() {
            super::default_device_name()
        } else {
            device_name.trim().to_string()
        };
        if let Ok(mut guard) = self.state.lock() {
            guard.device_name = resolved;
        }
    }

    /// 設定收到 HEIC/HEIF 照片時是否自動轉為 JPG
    pub fn set_convert_heic_to_jpg(&self, enabled: bool) {
        if let Ok(mut guard) = self.state.lock() {
            guard.convert_heic_to_jpg = enabled;
        }
    }

    /// #31 設定收檔時是否依副檔名自動分類子資料夾
    pub fn set_auto_classify_by_ext(&self, enabled: bool) {
        if let Ok(mut guard) = self.state.lock() {
            guard.auto_classify_by_ext = enabled;
        }
    }

    /// #18 設定是否啟用手機瀏覽器遠端遙控面板（Web Remote）
    pub fn set_remote_enabled(&self, enabled: bool) {
        if let Ok(mut guard) = self.state.lock() {
            guard.remote_enabled = enabled;
        }
    }

    /// #20 設定顯示於網址與 QR Code 的偏好區網 IPv4
    pub fn set_lan_ip(&mut self, ip: String) {
        if !ip.trim().is_empty() {
            self.lan_ip = ip.trim().to_string();
        }
    }

    /// 取出尚未由 UI 處理過的新收件事件（供自動複製剪貼簿與跳出通知）
    pub fn take_new_received(&self) -> Vec<WebDropReceivedEvent> {
        self.state
            .lock()
            .map(|mut g| std::mem::take(&mut g.unseen_received))
            .unwrap_or_default()
    }

    /// 動態取代目前分享的檔案清單（向下相容）
    pub fn update_files(&self, new_files: Vec<PathBuf>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.items.clear();
            for p in new_files {
                let seq = guard.next_item_seq;
                if let Some(item) = build_file_share_item(seq, &p) {
                    guard.next_item_seq += 1;
                    guard.items.push(item);
                }
            }
        }
    }

    /// 新增一個本機檔案至電腦分享清單
    pub fn add_share_file(&self, path: &Path) -> Result<WebShareItem, String> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "Web Drop 狀態鎖定失敗".to_string())?;
        let seq = guard.next_item_seq;
        let item = build_file_share_item(seq, path)
            .ok_or_else(|| format!("找不到要分享的檔案：{}", path.display()))?;
        guard.next_item_seq += 1;
        guard.items.insert(0, item.clone());
        guard.items.truncate(24);
        Ok(item)
    }

    /// 新增一段文字或網址至電腦分享清單
    pub fn add_share_text(&self, text: &str) -> Result<WebShareItem, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("分享文字不可為空。".to_string());
        }
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "Web Drop 狀態鎖定失敗".to_string())?;
        let seq = guard.next_item_seq;
        guard.next_item_seq += 1;

        let is_url = (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
            && !trimmed.contains(char::is_whitespace);
        let single_line = trimmed.replace(['\r', '\n'], " ");
        let title = if single_line.chars().count() > 48 {
            let cut: String = single_line.chars().take(48).collect();
            format!("{}…", cut)
        } else {
            single_line
        };

        let item = WebShareItem {
            id: format!("s{}", seq),
            kind: if is_url {
                WebShareKind::Url
            } else {
                WebShareKind::Text
            },
            title,
            file_name: String::new(),
            mime_type: if is_url {
                "text/uri-list".to_string()
            } else {
                "text/plain".to_string()
            },
            size: text.len() as u64,
            file_path: None,
            memory_bytes: None,
            text: text.to_string(),
        };
        guard.items.insert(0, item.clone());
        guard.items.truncate(24);
        Ok(item)
    }

    /// 新增本機照片檔案至手機 Web Drop 清單（供行動網頁直接顯示內嵌縮圖預覽）
    pub fn add_share_photo_file(&self, path: &Path) -> Result<WebShareItem, String> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "Web Drop 狀態鎖定失敗".to_string())?;
        let seq = guard.next_item_seq;
        let mut item = build_file_share_item(seq, path)
            .ok_or_else(|| format!("找不到要分享的照片：{}", path.display()))?;
        item.kind = WebShareKind::Image;
        if item.mime_type == "application/octet-stream" {
            item.mime_type = "image/jpeg".to_string();
        }
        guard.next_item_seq += 1;
        guard.items.insert(0, item.clone());
        guard.items.truncate(24);
        Ok(item)
    }

    /// 新增記憶體中的 PNG 圖片（例如剪貼簿截圖）至手機 Web Drop 清單
    pub fn add_share_image_bytes(
        &self,
        png_bytes: Vec<u8>,
        label: &str,
    ) -> Result<WebShareItem, String> {
        if png_bytes.is_empty() {
            return Err("圖片內容不可為空。".to_string());
        }
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "Web Drop 狀態鎖定失敗".to_string())?;
        let seq = guard.next_item_seq;
        guard.next_item_seq += 1;
        let file_name = format!("Clip_{}.png", unix_millis());
        let title = if label.trim().is_empty() {
            format!("剪貼簿圖片（{}）", file_name)
        } else {
            label.trim().to_string()
        };
        let item = WebShareItem {
            id: format!("img{}", seq),
            kind: WebShareKind::Image,
            title,
            file_name,
            mime_type: "image/png".to_string(),
            size: png_bytes.len() as u64,
            file_path: None,
            memory_bytes: Some(Arc::new(png_bytes)),
            text: String::new(),
        };
        guard.items.insert(0, item.clone());
        guard.items.truncate(24);
        Ok(item)
    }

    /// 移除指定分享項目
    pub fn remove_share_item(&self, id: &str) {
        if let Ok(mut guard) = self.state.lock() {
            guard.items.retain(|it| it.id != id);
        }
    }

    /// 清空電腦分享清單
    pub fn clear_share_items(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.items.clear();
        }
    }

    /// 取得目前分享項目快照
    pub fn share_items(&self) -> Vec<WebShareItem> {
        self.state
            .lock()
            .map(|g| g.items.clone())
            .unwrap_or_default()
    }

    /// 取得近期從手機收到的檔案與文字紀錄
    pub fn recent_received(&self) -> Vec<WebDropReceivedEvent> {
        self.state
            .lock()
            .map(|g| g.received.clone())
            .unwrap_or_default()
    }

    /// 立即停止伺服器並釋放執行緒與 Port
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for WebDropServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 嚴格檢查是否為 RFC1918 私有區網 IP 或本機 Loopback（IPv4 或 IPv4-mapped IPv6）
pub fn is_rfc1918_or_loopback(ip: IpAddr) -> bool {
    let v4 = match ip {
        IpAddr::V4(addr) => addr,
        IpAddr::V6(addr) => {
            if addr.is_loopback() {
                return true;
            }
            match addr.to_ipv4_mapped() {
                Some(mapped) => mapped,
                None => return false,
            }
        }
    };
    let octets = v4.octets();
    v4.is_loopback()
        || octets[0] == 10
        || (octets[0] == 192 && octets[1] == 168)
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
}

/// 防 Zip-Slip 路徑穿越檢查：確保目標嚴格落在 `base_dir` 之內
pub fn sanitize_relative_path(base_dir: &Path, relative: &str) -> Option<PathBuf> {
    if relative.contains('\0') {
        return None;
    }
    let normalized = relative.replace('\\', "/");
    let mut clean = PathBuf::new();
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s.is_empty() || s.contains(':') {
                    return None;
                }
                clean.push(seg);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        return None;
    }
    Some(base_dir.join(clean))
}

fn sanitize_windows_reserved_name(name: &str) -> String {
    let stem = match name.split_once('.') {
        Some((s, _)) => s,
        None => name,
    };
    let upper = stem.to_ascii_uppercase();
    let is_reserved = matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if is_reserved {
        format!("_{name}")
    } else {
        name.to_string()
    }
}

fn sanitize_incoming_filename(raw_name: &str) -> String {
    let fallback_name = "upload.bin";
    let file_only = Path::new(raw_name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(fallback_name);

    let mut safe_name = String::with_capacity(file_only.len());
    for c in file_only.chars() {
        if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
            safe_name.push('_');
        } else {
            safe_name.push(c);
        }
    }
    let safe_name = safe_name.trim().trim_matches('.');
    if safe_name.is_empty() {
        fallback_name.to_string()
    } else {
        sanitize_windows_reserved_name(safe_name)
    }
}

/// 建立不覆蓋既有檔案的安全收檔路徑（防 Zip-Slip + Windows 保留字消毒 + 同名自動編號）
pub fn build_unique_incoming_path(base_dir: &Path, raw_name: &str) -> PathBuf {
    let fallback_name = "upload.bin";
    let final_name = sanitize_incoming_filename(raw_name);
    let candidate = sanitize_relative_path(base_dir, &final_name)
        .unwrap_or_else(|| base_dir.join(fallback_name));
    if !candidate.exists() {
        return candidate;
    }

    let stem = candidate
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("upload");
    let ext = candidate
        .extension()
        .and_then(|s| s.to_str())
        .map(|e| format!(".{}", e))
        .unwrap_or_default();

    for idx in 1..10_000u32 {
        let numbered = base_dir.join(format!("{} ({}){}", stem, idx, ext));
        if !numbered.exists() {
            return numbered;
        }
    }
    base_dir.join(format!("{}_{}{}", stem, unix_millis(), ext))
}

/// 以原子性 `create_new(true)` 建立唯一收檔，徹底消除並行同名上傳覆寫 TOCTOU 競態。
pub fn create_unique_incoming_file(
    base_dir: &Path,
    raw_name: &str,
) -> std::io::Result<(PathBuf, File)> {
    let _ = fs::create_dir_all(base_dir);
    let fallback_name = "upload.bin";
    let final_name = sanitize_incoming_filename(raw_name);
    let base = sanitize_relative_path(base_dir, &final_name)
        .unwrap_or_else(|| base_dir.join(fallback_name));

    let try_open = |p: &Path| {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(p)
    };

    match try_open(&base) {
        Ok(f) => return Ok((base, f)),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }

    let stem = base
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("upload");
    let ext = base
        .extension()
        .and_then(|s| s.to_str())
        .map(|e| format!(".{}", e))
        .unwrap_or_default();

    for idx in 1..10_000u32 {
        let numbered = base_dir.join(format!("{} ({}){}", stem, idx, ext));
        match try_open(&numbered) {
            Ok(f) => return Ok((numbered, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    let fallback = base_dir.join(format!("{}_{}{}", stem, unix_millis(), ext));
    let f = try_open(&fallback)?;
    Ok((fallback, f))
}

/// 列舉本機所有啟用中的私有區網（RFC1918）IPv4 位址（透過 `GetIpAddrTable` 零額外 WinSock 相依）。
pub fn list_local_rfc1918_ipv4s() -> Vec<Ipv4Addr> {
    use windows::Win32::NetworkManagement::IpHelper::{GetIpAddrTable, MIB_IPADDRROW_XP, MIB_IPADDRTABLE};

    let mut result = Vec::<Ipv4Addr>::new();
    let mut size: u32 = 4096;
    let mut buf = vec![0u8; size as usize];

    let rc = unsafe {
        GetIpAddrTable(
            Some(buf.as_mut_ptr() as *mut MIB_IPADDRTABLE),
            &mut size,
            false,
        )
    };
    if rc == 122 {
        // ERROR_INSUFFICIENT_BUFFER
        buf.resize(size as usize, 0);
        let rc2 = unsafe {
            GetIpAddrTable(
                Some(buf.as_mut_ptr() as *mut MIB_IPADDRTABLE),
                &mut size,
                false,
            )
        };
        if rc2 != 0 {
            return result;
        }
    } else if rc != 0 {
        return result;
    }

    if buf.len() < std::mem::size_of::<u32>() {
        return result;
    }
    let count = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    let rows_ptr = unsafe {
        let table = &*(buf.as_ptr() as *const MIB_IPADDRTABLE);
        table.table.as_ptr()
    };
    let max_rows = (buf.len().saturating_sub(std::mem::size_of::<u32>()))
        / std::mem::size_of::<MIB_IPADDRROW_XP>();
    let n = count.min(max_rows);

    for i in 0..n {
        let row = unsafe { *rows_ptr.add(i) };
        let ip = Ipv4Addr::from(row.dwAddr.to_ne_bytes());
        if !ip.is_loopback() && is_rfc1918_or_loopback(IpAddr::V4(ip)) && !result.contains(&ip) {
            result.push(ip);
        }
    }
    // 優先將常見家庭/辦公區網（192.168.x.x -> 10.x.x.x -> 172.16-31.x.x）排在前面
    result.sort_by_key(|ip| {
        let o = ip.octets();
        if o[0] == 192 && o[1] == 168 {
            0u8
        } else if o[0] == 10 {
            1u8
        } else {
            2u8
        }
    });
    result
}

/// 偵測本機首選實體私有區網 IPv4（僅回傳符合 RFC1918 的位址，避免與自家 403 防火牆衝突）
pub fn detect_local_lan_ip() -> Option<String> {
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        // 僅透過路由表解析出口介面，不會實際傳送封包
        if sock
            .connect("192.0.2.1:80")
            .ok()
            .or_else(|| sock.connect("8.8.8.8:80").ok())
            .is_some()
        {
            if let Ok(local) = sock.local_addr() {
                let ip = local.ip();
                if is_rfc1918_or_loopback(ip) && !ip.is_loopback() {
                    return Some(ip.to_string());
                }
            }
        }
    }
    list_local_rfc1918_ipv4s().into_iter().next().map(|ip| ip.to_string())
}

fn default_receive_dir() -> PathBuf {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let dl = PathBuf::from(profile).join("Downloads").join("VeynticDrop");
        return dl;
    }
    std::env::temp_dir().join("VeynticDrop")
}

fn bind_with_fallback(preferred_port: u16) -> Result<TcpListener, String> {
    if preferred_port == 0 {
        return TcpListener::bind(("0.0.0.0", 0))
            .map_err(|e| format!("無法分配 Web Drop 隨機連接埠：{}", e));
    }
    for offset in 0..=8u16 {
        if let Some(p) = preferred_port.checked_add(offset) {
            if let Ok(listener) = TcpListener::bind(("0.0.0.0", p)) {
                return Ok(listener);
            }
        }
    }
    TcpListener::bind(("0.0.0.0", 0))
        .map_err(|e| format!("無法啟動 Web Drop 監聽（預設 Port {} 已被佔用）：{}", preferred_port, e))
}

fn build_file_share_item(seq: u64, path: &Path) -> Option<WebShareItem> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| format!("file_{}", seq));
    let mime = guess_webdrop_mime(&name);
    let kind = if mime.starts_with("image/") {
        WebShareKind::Image
    } else {
        WebShareKind::File
    };
    Some(WebShareItem {
        id: format!("f{}", seq),
        kind,
        title: name.clone(),
        file_name: name,
        mime_type: mime.to_string(),
        size: meta.len(),
        file_path: Some(path.to_path_buf()),
        memory_bytes: None,
        text: String::new(),
    })
}

fn guess_webdrop_mime(file_name: &str) -> &'static str {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "heic" | "heif" => "image/heic",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "txt" | "md" | "log" => "text/plain",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

fn generate_pairing_code() -> String {
    let mut entropy = [0u8; 8];
    let ok = unsafe {
        use windows::Win32::Security::Cryptography::{
            BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        };
        BCryptGenRandom(None, &mut entropy, BCRYPT_USE_SYSTEM_PREFERRED_RNG).is_ok()
    };
    let val = if ok {
        u64::from_le_bytes(entropy)
    } else {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(123_456);
        nanos ^ (std::process::id() as u64).wrapping_mul(0x9E37_79B9)
    };
    let code = (val % 900_000) + 100_000;
    format!("{:06}", code)
}

fn unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn fixed_time_eq(a: &str, b: &str) -> bool {
    let x = a.trim().as_bytes();
    let y = b.trim().as_bytes();
    if x.is_empty() || x.len() != y.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&bx, &by) in x.iter().zip(y.iter()) {
        diff |= bx ^ by;
    }
    diff == 0
}

fn check_and_update_rate_limit(
    state: &Arc<Mutex<WebDropState>>,
    ip_key: &str,
    authed: bool,
    record_failure: bool,
) -> bool {
    let Ok(mut guard) = state.lock() else {
        return false;
    };
    let now = Instant::now();
    if let Some(list) = guard.failed_auth_by_ip.get_mut(ip_key) {
        list.retain(|&t| now.duration_since(t) < AUTH_RATE_LIMIT_WINDOW);
        if list.len() >= MAX_FAILED_AUTH_ATTEMPTS {
            return true;
        }
    }
    if authed {
        guard.failed_auth_by_ip.remove(ip_key);
    } else if record_failure {
        if guard.failed_auth_by_ip.len() > 256 {
            guard.failed_auth_by_ip.clear();
        }
        guard
            .failed_auth_by_ip
            .entry(ip_key.to_string())
            .or_default()
            .push(now);
    }
    false
}

struct ParsedHttpRequest {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    leftover: Vec<u8>,
}

fn read_http_request(stream: &mut TcpStream) -> std::io::Result<Option<ParsedHttpRequest>> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let mut header_end: Option<usize> = None;

    while buf.len() < 64 * 1024 {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = Some(pos);
            break;
        }
    }

    let Some(end_idx) = header_end else {
        return Ok(None);
    };

    let head_str = String::from_utf8_lossy(&buf[..end_idx]);
    let mut lines = head_str.split("\r\n");
    let first_line = lines.next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let raw_target = parts.next().unwrap_or("/");

    let (raw_path, raw_query) = raw_target.split_once('?').unwrap_or((raw_target, ""));
    let path = percent_decode(raw_path);
    let query = parse_query(raw_query);

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let leftover = buf[end_idx + 4..].to_vec();
    Ok(Some(ParsedHttpRequest {
        method,
        path,
        query,
        headers,
        leftover,
    }))
}

fn handle_client(
    mut stream: TcpStream,
    peer_addr: SocketAddr,
    state: &Arc<Mutex<WebDropState>>,
) -> std::io::Result<()> {
    if !is_rfc1918_or_loopback(peer_addr.ip()) {
        return write_json(
            &mut stream,
            "403 Forbidden",
            r#"{"ok":false,"error":"僅允許私有區域網路連線"}"#,
        );
    }

    let Some(req) = read_http_request(&mut stream)? else {
        return Ok(());
    };

    // 瀏覽器自動請求網站圖示，直接回 404 且不計入配對碼失敗速率限制，避免誤觸 429 封鎖
    if (req.method == "GET" || req.method == "HEAD")
        && (req.path == "/favicon.ico" || req.path.starts_with("/apple-touch-icon"))
    {
        return write_simple(&mut stream, "404 Not Found", "Not Found");
    }

    // #32 PWA Manifest 與向量圖示（免配對碼、不計入 429 速率限制）
    if req.method == "GET" && req.path == "/manifest.json" {
        let body = r##"{"name":"Veyntic 極速快傳","short_name":"VeynticDrop","start_url":"/","display":"standalone","background_color":"#0a0d14","theme_color":"#38bdf8","icons":[{"src":"/icon.svg","sizes":"any","type":"image/svg+xml"}]}"##;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/manifest+json; charset=utf-8\r\nCache-Control: public, max-age=86400\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        return stream.write_all(resp.as_bytes());
    }
    if req.method == "GET" && req.path == "/icon.svg" {
        let body = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0%" stop-color="#38bdf8"/><stop offset="100%" stop-color="#6366f1"/></linearGradient></defs><rect width="128" height="128" rx="28" fill="url(#g)"/><path d="M32 38l32 56 32-56h-16L64 68 48 38z" fill="#fff"/></svg>"##;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml; charset=utf-8\r\nCache-Control: public, max-age=86400\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        return stream.write_all(resp.as_bytes());
    }

    let ip_key = peer_addr.ip().to_string();
    let (expected_code, device_name) = state
        .lock()
        .map(|g| (g.pairing_code.clone(), g.device_name.clone()))
        .unwrap_or_else(|_| (String::new(), super::default_device_name()));

    let provided_code = req
        .query
        .get("code")
        .or_else(|| req.query.get("t"))
        .or_else(|| req.headers.get("x-veyntic-token"))
        .map(|s| s.as_str())
        .unwrap_or("");

    let is_root_get = req.method == "GET" && (req.path == "/" || req.path.is_empty());
    let has_attempt = !provided_code.trim().is_empty();
    let authed = fixed_time_eq(provided_code, &expected_code);

    if check_and_update_rate_limit(state, &ip_key, authed, has_attempt || !is_root_get) {
        let body = r#"{"ok":false,"error":"配對碼錯誤次數過多，請稍候 60 秒再試。"}"#;
        let resp = format!(
            "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json; charset=utf-8\r\nRetry-After: 60\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        return stream.write_all(resp.as_bytes());
    }

    if is_root_get {
        if authed {
            let remote_on = state.lock().map(|g| g.remote_enabled).unwrap_or(false);
            let html = build_mobile_web_app_html(&device_name, &expected_code, remote_on);
            return write_html(&mut stream, "200 OK", &html);
        }
        if has_attempt {
            let body = "<h1>403 配對碼無效</h1><p>請使用 Veyntic 工具面板顯示的正確網址與 6 位數配對碼。</p>";
            return write_html(&mut stream, "403 Forbidden", body);
        }
        let html = build_unlock_page_html(&device_name);
        return write_html(&mut stream, "200 OK", &html);
    }

    if !authed {
        return write_json(
            &mut stream,
            "403 Forbidden",
            r#"{"ok":false,"error":"配對碼無效或已更新，請重新掃描 QR Code。"}"#,
        );
    }

    if req.method == "GET" && req.path == "/api/webdrop/status" {
        let (shares, recent) = state
            .lock()
            .map(|g| (g.items.clone(), g.received.iter().take(8).cloned().collect::<Vec<_>>()))
            .unwrap_or_default();
        let json = serde_json::json!({
            "ok": true,
            "deviceName": device_name,
            "shares": shares,
            "recent": recent,
        })
        .to_string();
        return write_json(&mut stream, "200 OK", &json);
    }

    if req.method == "POST" && req.path == "/api/webdrop/upload" {
        return handle_upload(&mut stream, &req, &ip_key, state);
    }

    if req.method == "POST" && req.path == "/api/webdrop/text" {
        return handle_text_upload(&mut stream, &req, &ip_key, state);
    }

    if req.method == "POST" && req.path == "/api/remote" {
        let remote_on = state.lock().map(|g| g.remote_enabled).unwrap_or(false);
        if !remote_on {
            return write_json(&mut stream, "403 Forbidden", r#"{"ok":false,"error":"尚未啟用遠端遙控（請至設定 → Veyntic 開啟）"}"#);
        }
        let action = req.query.get("action").map(|s| s.as_str()).unwrap_or("");
        return match execute_remote_action(action) {
            Ok(msg) => {
                let json = serde_json::json!({ "ok": true, "message": msg }).to_string();
                write_json(&mut stream, "200 OK", &json)
            }
            Err(err) => {
                let json = serde_json::json!({ "ok": false, "error": err }).to_string();
                write_json(&mut stream, "400 Bad Request", &json)
            }
        };
    }

    if req.method == "GET" || req.method == "HEAD" {
        if let Some(idx_str) = req.path.strip_prefix("/api/webdrop/download/") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                let item = state.lock().ok().and_then(|g| g.items.get(idx).cloned());
                return handle_download(&mut stream, &req, item);
            }
            return write_simple(&mut stream, "400 Bad Request", "Invalid index");
        }
        if req.path == "/api/webdrop/download" {
            let target_id = req.query.get("id").map(|s| s.as_str()).unwrap_or("");
            let item = state
                .lock()
                .ok()
                .and_then(|g| g.items.iter().find(|it| it.id == target_id).cloned());
            return handle_download(&mut stream, &req, item);
        }
    }

    write_simple(&mut stream, "404 Not Found", "Not Found")
}

struct LimitedFileWriter<'a> {
    file: &'a mut File,
    written: u64,
    limit: u64,
    exceeded: bool,
}

impl<'a> Write for LimitedFileWriter<'a> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.written.saturating_add(buf.len() as u64) > self.limit {
            self.exceeded = true;
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "上傳檔案超過大小上限",
            ));
        }
        self.file.write_all(buf)?;
        self.written += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

fn handle_upload(
    stream: &mut TcpStream,
    req: &ParsedHttpRequest,
    ip_key: &str,
    state: &Arc<Mutex<WebDropState>>,
) -> std::io::Result<()> {
    let raw_name = req
        .query
        .get("name")
        .or_else(|| req.headers.get("x-file-name"))
        .map(|s| s.as_str())
        .unwrap_or("phone_upload.bin");

    let is_chunked = req
        .headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let content_len: u64 = if is_chunked {
        0
    } else {
        match req.headers.get("content-length") {
            Some(raw) => match raw.trim().parse::<u64>() {
                Ok(n) => n,
                Err(_) => {
                    return write_json(
                        stream,
                        "400 Bad Request",
                        r#"{"ok":false,"error":"無效的 Content-Length 標頭"}"#,
                    );
                }
            },
            None => {
                return write_json(
                    stream,
                    "411 Length Required",
                    r#"{"ok":false,"error":"缺少 Content-Length 標頭"}"#,
                );
            }
        }
    };
    if !is_chunked && content_len > MAX_UPLOAD_BYTES {
        return write_json(
            stream,
            "413 Payload Too Large",
            r#"{"ok":false,"error":"檔案超過單檔上限"}"#,
        );
    }

    let (base_receive_dir, convert_heic, auto_classify) = state
        .lock()
        .map(|g| (g.receive_dir.clone(), g.convert_heic_to_jpg, g.auto_classify_by_ext))
        .unwrap_or_else(|_| (default_receive_dir(), true, false));
    let receive_dir = super::resolve_classified_dir(&base_receive_dir, raw_name, auto_classify);
    let _ = fs::create_dir_all(&receive_dir);

    let (dest_path, mut file) = match create_unique_incoming_file(&receive_dir, raw_name) {
        Ok(pair) => pair,
        Err(e) => {
            return write_json(
                stream,
                "500 Internal Server Error",
                &serde_json::json!({"ok": false, "error": format!("無法建立收檔：{}", e)}).to_string(),
            );
        }
    };

    let written: u64 = if is_chunked {
        let mut limited = LimitedFileWriter {
            file: &mut file,
            written: 0,
            limit: MAX_UPLOAD_BYTES,
            exceeded: false,
        };
        match super::localsend::decode_chunked_to_writer(stream, &req.leftover, &mut limited) {
            Ok(n) => n,
            Err(_) => {
                let exceeded = limited.exceeded;
                drop(limited);
                drop(file);
                let _ = fs::remove_file(&dest_path);
                if exceeded {
                    return write_json(
                        stream,
                        "413 Payload Too Large",
                        r#"{"ok":false,"error":"檔案超過單檔上限"}"#,
                    );
                }
                return write_json(
                    stream,
                    "400 Bad Request",
                    r#"{"ok":false,"error":"分塊上傳中斷或資料無效"}"#,
                );
            }
        }
    } else {
        let mut written = 0u64;
        if content_len > 0 && !req.leftover.is_empty() {
            let take = (req.leftover.len() as u64).min(content_len) as usize;
            if file.write_all(&req.leftover[..take]).is_err() {
                drop(file);
                let _ = fs::remove_file(&dest_path);
                return write_json(
                    stream,
                    "500 Internal Server Error",
                    r#"{"ok":false,"error":"寫入檔案失敗"}"#,
                );
            }
            written += take as u64;
        }

        let mut buf = [0u8; 65536];
        while content_len > written {
            let want = ((content_len - written) as usize).min(buf.len());
            match stream.read(&mut buf[..want]) {
                Ok(0) => break,
                Ok(n) => {
                    if file.write_all(&buf[..n]).is_err() {
                        drop(file);
                        let _ = fs::remove_file(&dest_path);
                        return write_json(
                            stream,
                            "500 Internal Server Error",
                            r#"{"ok":false,"error":"寫入檔案失敗"}"#,
                        );
                    }
                    written += n as u64;
                }
                Err(_) => {
                    drop(file);
                    let _ = fs::remove_file(&dest_path);
                    return write_json(
                        stream,
                        "400 Bad Request",
                        r#"{"ok":false,"error":"上傳連線中斷，檔案不完整"}"#,
                    );
                }
            }
        }

        if content_len > 0 && written != content_len {
            drop(file);
            let _ = fs::remove_file(&dest_path);
            return write_json(
                stream,
                "400 Bad Request",
                r#"{"ok":false,"error":"上傳資料不完整，已捨棄殘檔"}"#,
            );
        }
        written
    };

    if file.flush().is_err() {
        drop(file);
        let _ = fs::remove_file(&dest_path);
        return write_json(
            stream,
            "500 Internal Server Error",
            r#"{"ok":false,"error":"寫入磁碟失敗"}"#,
        );
    }
    drop(file);

    // 若手機透過掃碼快傳上傳 HEIC / HEIF 照片，依設定自動轉成通用 JPG（保留正確直橫方向）
    let (final_path, _) = super::image_convert::maybe_convert_incoming_heic_to_jpg(
        dest_path,
        &receive_dir,
        convert_heic,
    );
    let final_size = fs::metadata(&final_path).map(|m| m.len()).unwrap_or(written);

    let file_name = final_path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "upload.bin".to_string());

    if let Ok(mut guard) = state.lock() {
        let ev = WebDropReceivedEvent {
            kind: "file".to_string(),
            sender: format!("手機網頁 ({})", ip_key),
            summary: file_name.clone(),
            saved_path: Some(final_path),
            text_content: None,
        };
        guard.unseen_received.push(ev.clone());
        guard.received.insert(0, ev);
        guard.received.truncate(20);
    }

    let ok = serde_json::json!({
        "ok": true,
        "fileName": file_name,
        "size": final_size,
    })
    .to_string();
    write_json(stream, "200 OK", &ok)
}

fn handle_text_upload(
    stream: &mut TcpStream,
    req: &ParsedHttpRequest,
    ip_key: &str,
    state: &Arc<Mutex<WebDropState>>,
) -> std::io::Result<()> {
    let is_chunked = req
        .headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));

    let body: Vec<u8> = if is_chunked {
        struct LimitedTextBuf {
            buf: Vec<u8>,
            exceeded: bool,
        }
        impl Write for LimitedTextBuf {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                if self.buf.len().saturating_add(data.len()) > MAX_TEXT_BYTES {
                    self.exceeded = true;
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "文字超過上限",
                    ));
                }
                self.buf.extend_from_slice(data);
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut writer = LimitedTextBuf {
            buf: Vec::new(),
            exceeded: false,
        };
        if super::localsend::decode_chunked_to_writer(stream, &req.leftover, &mut writer).is_err() {
            if writer.exceeded {
                return write_json(
                    stream,
                    "413 Payload Too Large",
                    r#"{"ok":false,"error":"文字內容超過 2 MiB 上限"}"#,
                );
            }
            return write_json(
                stream,
                "400 Bad Request",
                r#"{"ok":false,"error":"分塊文字上傳中斷或資料無效"}"#,
            );
        }
        writer.buf
    } else {
        let declared_len = req
            .headers
            .get("content-length")
            .and_then(|v| v.parse::<u64>().ok());
        if let Some(len) = declared_len {
            if len > MAX_TEXT_BYTES as u64 {
                return write_json(
                    stream,
                    "413 Payload Too Large",
                    r#"{"ok":false,"error":"文字內容超過 2 MiB 上限"}"#,
                );
            }
        } else if req.leftover.len() > MAX_TEXT_BYTES {
            return write_json(
                stream,
                "413 Payload Too Large",
                r#"{"ok":false,"error":"文字內容超過 2 MiB 上限"}"#,
            );
        }

        let content_len = declared_len
            .map(|v| v as usize)
            .unwrap_or(req.leftover.len());
        let mut body = Vec::with_capacity(content_len);
        body.extend_from_slice(&req.leftover[..req.leftover.len().min(content_len)]);
        let mut buf = [0u8; 8192];
        while body.len() < content_len {
            let want = (content_len - body.len()).min(buf.len());
            let n = stream.read(&mut buf[..want])?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&buf[..n]);
        }
        if declared_len.is_some() && body.len() < content_len {
            return write_json(
                stream,
                "400 Bad Request",
                r#"{"ok":false,"error":"文字上傳連線提早中斷"}"#,
            );
        }
        body
    };

    let raw = String::from_utf8_lossy(&body).to_string();
    let text = if raw.trim_start().starts_with('{') {
        serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .and_then(|v| v.get("text").and_then(|t| t.as_str()).map(|s| s.to_string()))
            .unwrap_or(raw)
    } else {
        raw
    };

    if text.trim().is_empty() {
        return write_json(
            stream,
            "400 Bad Request",
            r#"{"ok":false,"error":"文字內容不可為空"}"#,
        );
    }

    let summary: String = text.trim().chars().take(60).collect();
    if let Ok(mut guard) = state.lock() {
        let ev = WebDropReceivedEvent {
            kind: "text".to_string(),
            sender: format!("手機網頁 ({})", ip_key),
            summary,
            saved_path: None,
            text_content: Some(text),
        };
        guard.unseen_received.push(ev.clone());
        guard.received.insert(0, ev);
        guard.received.truncate(20);
    }

    write_json(stream, "200 OK", r#"{"ok":true}"#)
}

/// 產生相容中文與多國語系檔名的 `Content-Disposition`（含 ASCII fallback 與 RFC 5987 `filename*=UTF-8''...`）
fn build_content_disposition(disp_type: &str, raw_file_name: &str) -> String {
    let cleaned: String = raw_file_name
        .chars()
        .filter(|&c| !matches!(c, '"' | '\\' | '\r' | '\n' | '\0'))
        .collect();
    let effective = if cleaned.trim().is_empty() {
        "download".to_string()
    } else {
        cleaned
    };

    let mut ascii_fallback: String = effective
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && !matches!(c, ';' | '"' | '\\') {
                c
            } else if c == ' ' {
                ' '
            } else {
                '_'
            }
        })
        .collect();
    if ascii_fallback.trim_matches(|c| c == '_' || c == ' ').is_empty() {
        ascii_fallback = "download".to_string();
    }

    let mut rfc5987 = String::with_capacity(effective.len() * 3);
    for b in effective.as_bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
            )
        {
            rfc5987.push(*b as char);
        } else {
            rfc5987.push_str(&format!("%{:02X}", b));
        }
    }

    format!(
        "{}; filename=\"{}\"; filename*=UTF-8''{}",
        disp_type, ascii_fallback, rfc5987
    )
}

fn handle_download(
    stream: &mut TcpStream,
    req: &ParsedHttpRequest,
    item: Option<WebShareItem>,
) -> std::io::Result<()> {
    let Some(item) = item else {
        return write_simple(stream, "404 Not Found", "File not found");
    };
    let head_only = req.method == "HEAD";
    let inline_mode = req.query.get("inline").map(|v| v == "1").unwrap_or(false);
    let mime = if item.mime_type.is_empty() {
        "application/octet-stream"
    } else {
        item.mime_type.as_str()
    };
    let disp_type = if inline_mode { "inline" } else { "attachment" };
    let content_disp = build_content_disposition(disp_type, &item.file_name);
    let cache_ctrl = if item.kind == WebShareKind::Image || mime.starts_with("image/") {
        "private, max-age=60"
    } else {
        "no-store"
    };

    // 記憶體圖片（剪貼簿截圖 PNG）直接支援預覽、HEAD 與 Range 206
    if let Some(ref mem) = item.memory_bytes {
        let total_len = mem.len() as u64;
        if let Some(range_hdr) = req.headers.get("range") {
            let Some((start, end)) = parse_byte_range(range_hdr, total_len) else {
                let resp = format!(
                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    total_len
                );
                return stream.write_all(resp.as_bytes());
            };
            let slice = &mem[start as usize..=end as usize];
            let hdr = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Type: {}\r\nContent-Disposition: {}\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nCache-Control: {}\r\nConnection: close\r\n\r\n",
                mime, content_disp, start, end, total_len, slice.len(), cache_ctrl
            );
            stream.write_all(hdr.as_bytes())?;
            if !head_only {
                stream.write_all(slice)?;
            }
            return Ok(());
        }
        let hdr = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Disposition: {}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nCache-Control: {}\r\nConnection: close\r\n\r\n",
            mime, content_disp, total_len, cache_ctrl
        );
        stream.write_all(hdr.as_bytes())?;
        if !head_only {
            stream.write_all(mem)?;
        }
        return Ok(());
    }

    let Some(file_path) = item.file_path else {
        return write_simple(stream, "404 Not Found", "Item is not a file");
    };
    let Ok(mut file) = File::open(&file_path) else {
        return write_simple(stream, "404 Not Found", "Cannot open file");
    };
    let total_len = file.metadata()?.len();

    if let Some(range_hdr) = req.headers.get("range") {
        let Some((start, end)) = parse_byte_range(range_hdr, total_len) else {
            let resp = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                total_len
            );
            return stream.write_all(resp.as_bytes());
        };
        let slice_len = end - start + 1;
        let hdr = format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Type: {}\r\nContent-Disposition: {}\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nCache-Control: {}\r\nConnection: close\r\n\r\n",
            mime, content_disp, start, end, total_len, slice_len, cache_ctrl
        );
        stream.write_all(hdr.as_bytes())?;
        if !head_only {
            file.seek(SeekFrom::Start(start))?;
            let mut limited = file.take(slice_len);
            std::io::copy(&mut limited, stream)?;
        }
        return Ok(());
    }

    let hdr = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Disposition: {}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nCache-Control: {}\r\nConnection: close\r\n\r\n",
        mime, content_disp, total_len, cache_ctrl
    );
    stream.write_all(hdr.as_bytes())?;
    if !head_only {
        std::io::copy(&mut file, stream)?;
    }
    Ok(())
}

/// 解析 HTTP `Range: bytes=...` 單區段範圍
pub fn parse_byte_range(header: &str, total_len: u64) -> Option<(u64, u64)> {
    if total_len == 0 {
        return None;
    }
    let trimmed = header.trim();
    let rest = trimmed
        .strip_prefix("bytes=")
        .or_else(|| trimmed.strip_prefix("BYTES="))?;
    if rest.contains(',') {
        return None;
    }
    let (s_str, e_str) = rest.split_once('-')?;
    let s_trim = s_str.trim();
    let e_trim = e_str.trim();

    if s_trim.is_empty() {
        let suffix = e_trim.parse::<u64>().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total_len.saturating_sub(suffix);
        return Some((start, total_len - 1));
    }

    let start = s_trim.parse::<u64>().ok()?;
    if start >= total_len {
        return None;
    }
    let end = if e_trim.is_empty() {
        total_len - 1
    } else {
        e_trim.parse::<u64>().ok()?.min(total_len - 1)
    };
    if start <= end {
        Some((start, end))
    } else {
        None
    }
}

fn parse_query(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(percent_decode(k), percent_decode(v));
        } else {
            map.insert(percent_decode(pair), String::new());
        }
    }
    map
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn write_simple(stream: &mut TcpStream, status: &str, body: &str) -> std::io::Result<()> {
    let resp = format!(
        "HTTP/1.1 {}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        status,
        body.len(),
        body
    );
    stream.write_all(resp.as_bytes())
}

fn write_json(stream: &mut TcpStream, status: &str, json: &str) -> std::io::Result<()> {
    let resp = format!(
        "HTTP/1.1 {}\r\nContent-Type: application/json; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        status,
        json.len(),
        json
    );
    stream.write_all(resp.as_bytes())
}

fn write_html(stream: &mut TcpStream, status: &str, html: &str) -> std::io::Result<()> {
    let resp = format!(
        "HTTP/1.1 {}\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        status,
        html.len(),
        html
    );
    stream.write_all(resp.as_bytes())
}

fn html_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn build_unlock_page_html(device_name: &str) -> String {
    let safe = html_escape(device_name);
    format!(
        r#"<!doctype html><html lang="zh-Hant"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1,maximum-scale=1"><title>Veyntic 跨裝置快傳</title><style>body{{margin:0;min-height:100vh;background:#0b0e16;color:#f3f4f6;font-family:-apple-system,BlinkMacSystemFont,sans-serif;display:flex;align-items:center;justify-content:center;padding:20px}}.card{{width:100%;max-width:360px;background:rgba(24,30,45,.88);border:1px solid rgba(255,255,255,.12);border-radius:20px;padding:24px;text-align:center}}input{{width:100%;box-sizing:border-box;padding:12px;border-radius:12px;border:1px solid rgba(255,255,255,.18);background:#101522;color:#fff;font-size:20px;letter-spacing:6px;text-align:center;margin:14px 0}}button{{width:100%;padding:12px;border-radius:12px;border:0;background:linear-gradient(135deg,#38bdf8,#6366f1);color:#fff;font-size:16px;font-weight:600}}</style></head><body><div class="card"><h2>Veyntic 跨裝置快傳</h2><p style="color:#94a3b8;font-size:14px">請掃描「{safe}」主面板上的 QR Code，或輸入 6 位數配對碼：</p><form method="get" action="/"><input name="code" maxlength="6" inputmode="numeric" placeholder="000000" autocomplete="off" required><button type="submit">連線</button></form></div></body></html>"#
    )
}

/// #18 執行來自手機 Web Remote 的白名單媒體／簡報／鎖定指令（免提權原生 Win32 API）。
pub fn execute_remote_action(action: &str) -> Result<&'static str, String> {
    use windows::Win32::System::Shutdown::LockWorkStation;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY,
        VK_LEFT, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_RIGHT,
        VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP,
    };

    let send_vk = |vk: VIRTUAL_KEY| unsafe {
        let inputs = [
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT { wVk: vk, ..Default::default() },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT { wVk: vk, dwFlags: KEYEVENTF_KEYUP, ..Default::default() },
                },
            },
        ];
        let _ = SendInput(&inputs, size_of::<INPUT>() as i32);
    };

    match action {
        "play_pause" => { send_vk(VK_MEDIA_PLAY_PAUSE); Ok("已切換播放／暫停") }
        "prev" => { send_vk(VK_MEDIA_PREV_TRACK); Ok("已切至上一首") }
        "next" => { send_vk(VK_MEDIA_NEXT_TRACK); Ok("已切至下一首") }
        "vol_up" => { send_vk(VK_VOLUME_UP); send_vk(VK_VOLUME_UP); Ok("音量已調高") }
        "vol_down" => { send_vk(VK_VOLUME_DOWN); send_vk(VK_VOLUME_DOWN); Ok("音量已調低") }
        "mute" => { send_vk(VK_VOLUME_MUTE); Ok("已切換靜音") }
        "slide_prev" => { send_vk(VK_LEFT); Ok("簡報上一頁") }
        "slide_next" => { send_vk(VK_RIGHT); Ok("簡報下一頁") }
        "lock" => unsafe {
            let _ = LockWorkStation();
            Ok("已鎖定電腦")
        },
        _ => Err("不支援的遠端指令".into()),
    }
}

/// #20 取得附帶類型標籤（熱點／區網／企業網／虛擬網卡）的可用私有 IPv4 清單。
pub fn list_local_rfc1918_interfaces() -> Vec<(Ipv4Addr, &'static str)> {
    list_local_rfc1918_ipv4s()
        .into_iter()
        .map(|ip| {
            let o = ip.octets();
            let label = if o[0] == 192 && o[1] == 168 && o[2] == 137 {
                "熱點"
            } else if o[0] == 192 && o[1] == 168 {
                "區網"
            } else if o[0] == 10 {
                "企業/內網"
            } else {
                "虛擬/VPN"
            };
            (ip, label)
        })
        .collect()
}

fn build_mobile_web_app_html(device_name: &str, code: &str, remote_enabled: bool) -> String {
    let safe_name = html_escape(device_name);
    let safe_code = html_escape(code);
    let remote_section = if remote_enabled {
        format!(
            r#"<div style="margin:14px 0;padding:14px;border-radius:14px;background:rgba(255,255,255,0.06);border:1px solid rgba(255,255,255,0.12)">
<div style="font-weight:600;margin-bottom:10px">遠端遙控面板</div>
<div style="display:grid;grid-template-columns:repeat(3,1fr);gap:8px">
<button onclick="rm('prev')" style="padding:12px;border-radius:10px;border:0;background:#2a3240;color:#fff">⏮ 上一首</button>
<button onclick="rm('play_pause')" style="padding:12px;border-radius:10px;border:0;background:#3a7afe;color:#fff">⏯ 播放/暫停</button>
<button onclick="rm('next')" style="padding:12px;border-radius:10px;border:0;background:#2a3240;color:#fff">⏭ 下一首</button>
<button onclick="rm('vol_down')" style="padding:12px;border-radius:10px;border:0;background:#2a3240;color:#fff">🔉 音量-</button>
<button onclick="rm('mute')" style="padding:12px;border-radius:10px;border:0;background:#2a3240;color:#fff">🔇 靜音</button>
<button onclick="rm('vol_up')" style="padding:12px;border-radius:10px;border:0;background:#2a3240;color:#fff">🔊 音量+</button>
<button onclick="rm('slide_prev')" style="padding:12px;border-radius:10px;border:0;background:#2a3240;color:#fff">◀ 簡報上頁</button>
<button onclick="rm('slide_next')" style="padding:12px;border-radius:10px;border:0;background:#2a3240;color:#fff">▶ 簡報下頁</button>
<button onclick="if(confirm('確定鎖定電腦？'))rm('lock')" style="padding:12px;border-radius:10px;border:0;background:#6b2a34;color:#fff">🔒 鎖定</button>
</div><div id="rm-msg" style="margin-top:8px;font-size:12px;opacity:.8"></div></div>
<script>async function rm(a){{try{{const r=await fetch('/api/remote?action='+a+'&code={safe_code}',{{method:'POST'}});const j=await r.json();document.getElementById('rm-msg').textContent=j.message||j.error||'OK';}}catch(e){{document.getElementById('rm-msg').textContent='連線失敗';}}}}</script>"#
        )
    } else {
        String::new()
    };
    let html = format!(
        r###"<!doctype html><html lang="zh-Hant"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1,maximum-scale=1,viewport-fit=cover"><meta name="theme-color" content="#0a0d14" media="(prefers-color-scheme: dark)"><meta name="theme-color" content="#f1f5f9" media="(prefers-color-scheme: light)"><link rel="manifest" href="/manifest.json"><link rel="icon" type="image/svg+xml" href="/icon.svg"><link rel="apple-touch-icon" href="/icon.svg"><title>Veyntic 極速快傳 · {safe_name}</title><style>:root{{--bg:#0a0d14;--bg2:#172554;--card:rgba(22,28,42,.85);--line:rgba(255,255,255,.1);--txt:#f8fafc;--muted:#94a3b8;--acc:#38bdf8;--acc2:#6366f1;--ok:#34d399;--input-bg:rgba(10,13,20,.7)}}@media(prefers-color-scheme:light){{:root{{--bg:#f1f5f9;--bg2:#dbeafe;--card:rgba(255,255,255,.92);--line:rgba(15,23,42,.12);--txt:#0f172a;--muted:#475569;--acc:#0284c7;--acc2:#4f46e5;--ok:#059669;--input-bg:rgba(241,245,249,.9)}}}}*{{box-sizing:border-box}}body{{margin:0;min-height:100vh;background:radial-gradient(circle at 20% 0%,var(--bg2) 0%,var(--bg) 55%);color:var(--txt);font-family:-apple-system,BlinkMacSystemFont,sans-serif;padding:16px 16px 36px}}.wrap{{max-width:520px;margin:0 auto}}.hdr{{display:flex;align-items:center;justify-content:space-between;margin-bottom:14px}}.brand{{font-size:19px;font-weight:700}}.sub{{font-size:12px;color:var(--muted)}}.pill{{font-size:11px;padding:4px 10px;border-radius:999px;background:rgba(52,211,153,.16);color:var(--ok);border:1px solid rgba(52,211,153,.35)}}.tabs{{display:grid;grid-template-columns:1fr 1fr;gap:8px;margin-bottom:14px;background:rgba(255,255,255,.04);padding:4px;border-radius:14px;border:1px solid var(--line)}}.tab{{border:0;background:transparent;color:var(--muted);padding:10px;border-radius:11px;font-size:14px;font-weight:600;cursor:pointer}}.tab.on{{background:linear-gradient(135deg,var(--acc),var(--acc2));color:#fff}}.card{{background:var(--card);border:1px solid var(--line);border-radius:18px;padding:16px;margin-bottom:12px;backdrop-filter:blur(16px)}}.grid2{{display:grid;grid-template-columns:1fr 1fr;gap:10px}}.drop{{border:1.5px dashed rgba(56,189,248,.5);border-radius:16px;padding:18px 12px;text-align:center;background:rgba(56,189,248,.07);cursor:pointer}}.drop.alt{{border-color:rgba(99,102,241,.55);background:rgba(99,102,241,.08)}}.btn{{border:0;border-radius:12px;padding:10px 14px;font-size:14px;font-weight:600;color:#fff;background:linear-gradient(135deg,var(--acc),var(--acc2));cursor:pointer;text-decoration:none;display:inline-block;text-align:center}}.btn.sec{{background:rgba(128,128,128,.15);color:var(--txt);border:1px solid var(--line)}}textarea{{width:100%;min-height:76px;border-radius:12px;border:1px solid var(--line);background:var(--input-bg);color:var(--txt);padding:11px;font-size:15px}}.row{{display:flex;gap:8px;align-items:center;justify-content:space-between;margin-top:10px}}.bar{{height:7px;background:rgba(255,255,255,.1);border-radius:999px;overflow:hidden;margin-top:10px;display:none}}.bar>div{{height:100%;width:0%;background:linear-gradient(90deg,var(--acc),var(--ok))}}.item{{padding:12px;border-radius:14px;background:rgba(255,255,255,.04);border:1px solid rgba(255,255,255,.08);margin-top:10px}}.item-top{{display:flex;align-items:center;justify-content:space-between;gap:10px}}.thumb{{width:100%;max-height:240px;object-fit:contain;border-radius:10px;margin-top:10px;background:rgba(0,0,0,.35)}}.toast{{font-size:13px;color:var(--ok);margin-top:8px;min-height:18px}}.hide{{display:none}}</style></head><body><div class="wrap"><div class="hdr"><div><div class="brand">Veyntic 極速快傳</div><div class="sub">已連線電腦：{safe_name}</div></div><div class="pill" id="netState">區網直連</div></div><div class="tabs"><button class="tab on" id="tabSend" onclick="showTab('send')">傳送到電腦</button><button class="tab" id="tabRecv" onclick="showTab('recv')">從電腦接收 (<span id="shareCnt">0</span>)</button></div><div id="paneSend"><div class="card"><div class="grid2"><div class="drop" onclick="document.getElementById('photoPick').click()"><b>選取照片</b><div style="font-size:12px;color:var(--muted);margin-top:4px">原畫質相簿／相機</div></div><div class="drop alt" onclick="document.getElementById('filePick').click()"><b>選取檔案</b><div style="font-size:12px;color:var(--muted);margin-top:4px">文件、影片、壓縮檔</div></div></div><input id="photoPick" type="file" accept="image/*" multiple style="display:none" onchange="uploadFiles(this.files,this)"><input id="filePick" type="file" multiple style="display:none" onchange="uploadFiles(this.files,this)"><div class="bar" id="upBar"><div id="upFill"></div></div><div class="toast" id="upMsg"></div></div><div class="card"><div style="font-size:13.5px;font-weight:600;margin-bottom:8px">傳送文字／網址到電腦</div><textarea id="txtBox" placeholder="貼上文字或網址，一鍵傳送至電腦…"></textarea><div class="row"><button class="btn sec" onclick="document.getElementById('txtBox').value=''">清空</button><button class="btn" onclick="sendText()">傳送文字</button></div></div></div><div id="paneRecv" class="hide"><div class="card"><div class="row" style="margin-top:0"><div style="font-size:14px;font-weight:600">電腦分享給手機的項目</div><button class="btn sec" style="padding:6px 10px;font-size:12px" onclick="refreshStatus()">重新整理</button></div><div id="shareList" style="margin-top:8px;color:var(--muted);font-size:13px">尚無待領取項目。</div></div></div></div><script>const CODE='{safe_code}';function showTab(w){{document.getElementById('paneSend').className=w==='send'?'':'hide';document.getElementById('paneRecv').className=w==='recv'?'':'hide';document.getElementById('tabSend').className='tab'+(w==='send'?' on':'');document.getElementById('tabRecv').className='tab'+(w==='recv'?' on':'');if(w==='recv')refreshStatus();}}function fmtSize(n){{if(n>=1048576)return (n/1048576).toFixed(2)+' MB';if(n>=1024)return (n/1024).toFixed(1)+' KB';return n+' B';}}function esc(s){{return (s||'').replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;').replace(/"/g,'&quot;');}}function uploadOne(f,i,tot){{return new Promise((res,rej)=>{{const x=new XMLHttpRequest();x.open('POST','/api/webdrop/upload?code='+encodeURIComponent(CODE)+'&name='+encodeURIComponent(f.name));x.upload.onprogress=e=>{{if(e.lengthComputable){{const p=Math.round((e.loaded/e.total)*100);document.getElementById('upFill').style.width=p+'%';document.getElementById('upMsg').textContent='傳送第 '+(i+1)+'/'+tot+' 個：'+f.name+' ('+p+'%)';}}}};x.onload=()=>x.status>=200&&x.status<300?res():rej(new Error('HTTP '+x.status));x.onerror=()=>rej(new Error('網路中斷'));x.send(f);}});}}async function uploadFiles(files,inputEl){{if(!files||!files.length)return;document.getElementById('upBar').style.display='block';try{{for(let i=0;i<files.length;i++)await uploadOne(files[i],i,files.length);document.getElementById('upFill').style.width='100%';document.getElementById('upMsg').textContent='✓ 已傳送 '+files.length+' 個項目至電腦！';if(inputEl)inputEl.value='';refreshStatus();}}catch(e){{document.getElementById('upMsg').textContent='傳送失敗：'+e.message;}}}}async function sendText(){{const b=document.getElementById('txtBox'),t=b.value.trim();if(!t)return;try{{const r=await fetch('/api/webdrop/text?code='+encodeURIComponent(CODE),{{method:'POST',headers:{{'Content-Type':'application/json'}},body:JSON.stringify({{text:t}})}});if(!r.ok)throw new Error('HTTP '+r.status);b.value='';document.getElementById('upMsg').textContent='✓ 文字已傳送至電腦！';}}catch(e){{document.getElementById('upMsg').textContent='傳送失敗：'+e.message;}}}}function copyText(txt){{if(navigator.clipboard&&navigator.clipboard.writeText)navigator.clipboard.writeText(txt).then(()=>alert('已複製到手機剪貼簿')).catch(()=>prompt('請長按複製：',txt));else prompt('請長按複製：',txt);}}let pollTimer=null;let lastSharesSig='';async function refreshStatus(){{try{{const r=await fetch('/api/webdrop/status?code='+encodeURIComponent(CODE));if(r.status===403||r.status===429){{if(pollTimer){{clearInterval(pollTimer);pollTimer=null;}}const ns=document.getElementById('netState');if(ns){{ns.textContent='配對碼已失效';ns.style.color='#f87171';ns.style.borderColor='rgba(248,113,113,.4)';}}return;}}if(!r.ok)return;const d=await r.json();const shares=d.shares||[];document.getElementById('shareCnt').textContent=shares.length;const sig=JSON.stringify(shares.map(s=>[s.id,s.size,s.title]));if(sig===lastSharesSig)return;lastSharesSig=sig;const sl=document.getElementById('shareList');if(!shares.length){{sl.innerHTML='尚無待領取項目。';return;}}sl.innerHTML=shares.map(s=>{{const isTxt=s.kind==='text'||s.kind==='url';const isImg=s.kind==='image';const dlUrl='/api/webdrop/download?code='+encodeURIComponent(CODE)+'&id='+encodeURIComponent(s.id);const btn=isTxt?'<button class="btn" style="padding:7px 11px;font-size:12.5px" data-copy="'+esc(s.text)+'" onclick="copyText(this.getAttribute(\'data-copy\'))">一鍵複製</button>':'<a class="btn" style="padding:7px 11px;font-size:12.5px" href="'+dlUrl+'">'+(isImg?'下載原圖':'下載')+'</a>';const preview=isImg?'<img class="thumb" src="'+dlUrl+'&inline=1" alt="'+esc(s.title)+'">':'';return '<div class="item"><div class="item-top"><div><div style="font-size:14px;font-weight:600;word-break:break-all">'+esc(s.title)+'</div><div style="font-size:11.5px;color:var(--muted)">'+fmtSize(s.size)+'</div></div>'+btn+'</div>'+preview+'</div>';}}).join('');}}catch(e){{}}}}refreshStatus();pollTimer=setInterval(refreshStatus,3000);</script></body></html>"###
    );
    html.replace("</body>", &format!("{remote_section}</body>"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http_roundtrip(port: u16, raw_request: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.write_all(raw_request.as_bytes()).unwrap();
        let mut resp = String::new();
        stream.read_to_string(&mut resp).unwrap();
        resp
    }

    #[test]
    fn webdrop_supports_pairing_head_range_upload_and_rate_limit() {
        let tmp_dir = std::env::temp_dir().join(format!("veyntic_wd_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp_dir);
        let sample = tmp_dir.join("sample.txt");
        fs::write(&sample, b"0123456789ABCDEF").unwrap();

        let mut server = WebDropServer::start_with_options(
            0,
            "TestPC".to_string(),
            tmp_dir.clone(),
            vec![sample.clone()],
        )
        .unwrap();
        let port = server.port;
        let code = server.pairing_code.clone();

        // 1. QR Code 點陣應能正確產出
        let qr = server.qr_matrix().expect("應成功產生 QR Code");
        assert!(qr.size >= 21);

        // 2. HEAD 應回傳 Content-Length: 16 與 Accept-Ranges: bytes
        let head = http_roundtrip(
            port,
            &format!(
                "HEAD /api/webdrop/download/0?code={} HTTP/1.1\r\nHost: localhost\r\n\r\n",
                code
            ),
        );
        assert!(head.starts_with("HTTP/1.1 200 OK"));
        assert!(head.contains("Content-Length: 16"));
        assert!(head.contains("Accept-Ranges: bytes"));

        // 3. Range 請求應回傳 206 Partial Content 與對應切片 "4567"
        let range = http_roundtrip(
            port,
            &format!(
                "GET /api/webdrop/download/0?code={} HTTP/1.1\r\nHost: localhost\r\nRange: bytes=4-7\r\n\r\n",
                code
            ),
        );
        assert!(range.starts_with("HTTP/1.1 206 Partial Content"));
        assert!(range.ends_with("4567"));

        // 4. 手機檔案上傳（含嘗試路徑穿越檔名）應淨化並安全存於收檔夾
        let upload_body = "hello-from-phone";
        let upload_req = format!(
            "POST /api/webdrop/upload?code={}&name=../../phone.txt HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{}",
            code,
            upload_body.len(),
            upload_body
        );
        let up_resp = http_roundtrip(port, &upload_req);
        assert!(up_resp.starts_with("HTTP/1.1 200 OK"));
        assert_eq!(
            fs::read_to_string(tmp_dir.join("phone.txt")).unwrap(),
            upload_body
        );

        // 5. 連續 10 次錯誤配對碼後第 11 次應觸發 429 速率限制
        for _ in 0..MAX_FAILED_AUTH_ATTEMPTS {
            let bad = http_roundtrip(port, "GET /?code=000000 HTTP/1.1\r\nHost: localhost\r\n\r\n");
            assert!(bad.starts_with("HTTP/1.1 403"));
        }
        let limited = http_roundtrip(port, "GET /?code=000000 HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(limited.starts_with("HTTP/1.1 429"));

        server.stop();
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn enforces_rfc1918_and_rejects_zip_slip() {
        assert!(is_rfc1918_or_loopback(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
        assert!(is_rfc1918_or_loopback(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))));
        assert!(is_rfc1918_or_loopback(IpAddr::V4(Ipv4Addr::new(172, 16, 1, 2))));
        assert!(is_rfc1918_or_loopback(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 88))));
        assert!(!is_rfc1918_or_loopback(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))));
        assert!(!is_rfc1918_or_loopback(IpAddr::V4(Ipv4Addr::new(172, 32, 0, 1))));

        let base = Path::new("C:\\SafeDir");
        assert!(sanitize_relative_path(base, "../evil.exe").is_none());
        assert!(sanitize_relative_path(base, "sub\\..\\..\\evil.exe").is_none());
        assert!(sanitize_relative_path(base, "C:\\Windows\\system32\\cmd.exe").is_none());
        assert_eq!(
            sanitize_relative_path(base, "docs/readme.txt"),
            Some(base.join("docs").join("readme.txt"))
        );
    }

    #[test]
    fn sanitizes_windows_reserved_names_and_creates_unique_files() {
        let dir = std::env::temp_dir().join(format!("veyntic_wd_resv_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let p_nul = build_unique_incoming_path(&dir, "NUL.jpg");
        assert_eq!(p_nul.file_name().and_then(|s| s.to_str()), Some("_NUL.jpg"));
        let p_con = build_unique_incoming_path(&dir, "con.txt");
        assert_eq!(p_con.file_name().and_then(|s| s.to_str()), Some("_con.txt"));

        let (p1, _f1) = create_unique_incoming_file(&dir, "dup.bin").unwrap();
        let (p2, _f2) = create_unique_incoming_file(&dir, "dup.bin").unwrap();
        assert_ne!(p1, p2);
        assert!(p1.exists() && p2.exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
