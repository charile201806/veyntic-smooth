//! 純 Rust LocalSend v2 相容區網互傳引擎（UDP Multicast 224.0.0.167:53317 + HTTP/HTTPS 雙模傳收）
//! - 關閉時零執行緒、零開啟連接埠
//! - UDP Multicast 自動發現同區網 LocalSend v2 裝置並定時廣播
//! - 本機動態產生 SHA-256 憑證指紋（Windows CryptoAPI / CNG）
//! - 支援 `/api/localsend/v2/{info,register,prepare-upload,upload,cancel}`
//! - 透過 Windows 原生 WinHTTP 支援 HTTPS（自動允許自簽憑證）與 HTTP 主動傳送檔案／文字至手機或電腦

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::webdrop::{create_unique_incoming_file, is_rfc1918_or_loopback, list_local_rfc1918_ipv4s};

/// WinHTTP 單次 HTTP 回應讀取上限（防止區網惡意無限長回應導致 OOM）
const MAX_HTTP_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
/// LocalSend 單檔接收上限（#22 放寬至 64 GiB，全程 u64 串流不進記憶體）與純文字訊息上限（1 MiB）
const MAX_LOCALSEND_UPLOAD_BYTES: u64 = 64 * 1024 * 1024 * 1024;
const MAX_LOCALSEND_TEXT_BYTES: u64 = 1024 * 1024;
/// LocalSend 同時處理 TCP 與 UDP `/register` 回呼的最大併發執行緒數
const MAX_CONCURRENT_TCP_CONNS: usize = 16;
const MAX_CONCURRENT_REG_THREADS: usize = 4;

/// LocalSend v2 預設 Multicast 群組位址
pub const LOCALSEND_MULTICAST_IP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 167);
/// LocalSend v2 預設 UDP / TCP 連接埠
pub const LOCALSEND_DEFAULT_PORT: u16 = 53317;
/// LocalSend 協定版本
pub const LOCALSEND_PROTOCOL_VERSION: &str = "2.0";

/// 同區網發現的 LocalSend 鄰近裝置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanPeer {
    pub fingerprint: String,
    pub alias: String,
    pub device_model: String,
    pub device_type: String,
    pub ip: String,
    pub port: u16,
    pub protocol: String,
    #[serde(skip)]
    pub last_seen: Option<Instant>,
}

/// 待使用者同意／拒絕的傳入請求快照（供 `ui-shell` 顯示通知或確認按鈕）
#[derive(Debug, Clone, Serialize)]
pub struct PendingTransferRequest {
    pub request_id: String,
    pub sender_alias: String,
    pub sender_ip: String,
    pub file_count: usize,
    pub total_bytes: u64,
    pub summary: String,
}

/// LocalSend 收件紀錄
#[derive(Debug, Clone, Serialize)]
pub struct LanReceivedItem {
    pub sender: String,
    pub kind: String,
    pub summary: String,
    pub saved_path: Option<PathBuf>,
    pub text_content: Option<String>,
}

struct PendingDecision {
    request: PendingTransferRequest,
    decision: Option<bool>,
}

#[derive(Clone)]
struct ReceiveFileDesc {
    id: String,
    file_name: String,
    size: u64,
    file_type: String,
    preview: Option<String>,
    token: String,
    received: bool,
    receiving: bool,
}

struct ReceiveSession {
    sender_alias: String,
    created: Instant,
    files: HashMap<String, ReceiveFileDesc>,
}

struct LocalSendShared {
    alias: String,
    fingerprint: String,
    port: u16,
    protocol: String,
    receive_dir: PathBuf,
    auto_accept: bool,
    convert_heic_to_jpg: bool,
    auto_classify_by_ext: bool,
    peers: HashMap<String, LanPeer>,
    sessions: HashMap<String, ReceiveSession>,
    pending: HashMap<String, Arc<(Mutex<PendingDecision>, Condvar)>>,
    received: Vec<LanReceivedItem>,
    unseen_received: Vec<LanReceivedItem>,
}

/// 啟動中的 LocalSend v2 相容服務實例（Drop 或 stop() 時釋放所有執行緒與連接埠）
pub struct LocalSendService {
    pub port: u16,
    pub fingerprint: String,
    running: Arc<AtomicBool>,
    shared: Arc<Mutex<LocalSendShared>>,
    handles: Mutex<Vec<JoinHandle<()>>>,
}

impl LocalSendService {
    /// 啟動 LocalSend v2 服務（`preferred_port` 預設 `53317`，佔用時自動退避；傳 `0` 自動分配）
    pub fn start(
        preferred_port: u16,
        device_name: String,
        receive_dir: PathBuf,
        auto_accept: bool,
        enable_multicast: bool,
    ) -> Result<Self, String> {
        let listener = bind_localsend_tcp(preferred_port)?;
        let actual_port = listener
            .local_addr()
            .map_err(|e| format!("無法取得 LocalSend TCP 監聽位址：{}", e))?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("設定 LocalSend 非阻塞失敗：{}", e))?;

        let alias = if device_name.trim().is_empty() {
            super::default_device_name()
        } else {
            device_name.trim().to_string()
        };
        let fingerprint = generate_local_fingerprint(&alias);

        let running = Arc::new(AtomicBool::new(true));
        let shared = Arc::new(Mutex::new(LocalSendShared {
            alias,
            fingerprint: fingerprint.clone(),
            port: actual_port,
            protocol: "http".to_string(),
            receive_dir,
            auto_accept,
            convert_heic_to_jpg: true,
            auto_classify_by_ext: false,
            peers: HashMap::new(),
            sessions: HashMap::new(),
            pending: HashMap::new(),
            received: Vec::new(),
            unseen_received: Vec::new(),
        }));

        let mut handles = Vec::new();

        // 1. TCP 接收執行緒（限制最大並行連線數防止執行緒耗盡）
        {
            let r = Arc::clone(&running);
            let s = Arc::clone(&shared);
            handles.push(thread::spawn(move || {
                let active_conns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
                while r.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, addr)) => {
                            if active_conns.load(Ordering::Relaxed) >= MAX_CONCURRENT_TCP_CONNS {
                                drop(stream);
                                continue;
                            }
                            active_conns.fetch_add(1, Ordering::Relaxed);
                            let active_guard = Arc::clone(&active_conns);
                            let s_req = Arc::clone(&s);
                            let spawned = thread::Builder::new()
                                .name("localsend-tcp".to_string())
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
                                    let _ = handle_tcp_client(stream, addr, &s_req);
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
            }));
        }

        // 2. UDP Multicast 發現與定時廣播執行緒（可於測試關閉以免搶佔 53317）
        if enable_multicast {
            let r_listen = Arc::clone(&running);
            let s_listen = Arc::clone(&shared);
            handles.push(thread::spawn(move || {
                run_udp_multicast_listener(r_listen, s_listen);
            }));

            let r_announce = Arc::clone(&running);
            let s_announce = Arc::clone(&shared);
            handles.push(thread::spawn(move || {
                run_udp_announce_loop(r_announce, s_announce);
            }));
        }

        Ok(Self {
            port: actual_port,
            fingerprint,
            running,
            shared,
            handles: Mutex::new(handles),
        })
    }

    /// 取得目前線上 LocalSend 裝置清單（自動過濾逾 45 秒未回報的離線裝置）
    pub fn peers(&self) -> Vec<LanPeer> {
        let Ok(mut guard) = self.shared.lock() else {
            return Vec::new();
        };
        let now = Instant::now();
        guard.peers.retain(|_, p| {
            p.last_seen
                .map(|t| now.duration_since(t) < Duration::from_secs(45))
                .unwrap_or(true)
        });
        let mut list: Vec<LanPeer> = guard.peers.values().cloned().collect();
        list.sort_by(|a, b| a.alias.cmp(&b.alias));
        list
    }

    /// 取得目前等待使用者確認的傳入請求清單
    pub fn pending_requests(&self) -> Vec<PendingTransferRequest> {
        let Ok(guard) = self.shared.lock() else {
            return Vec::new();
        };
        guard
            .pending
            .values()
            .filter_map(|entry| entry.0.lock().ok().map(|d| d.request.clone()))
            .collect()
    }

    /// 同意或拒絕指定的待確認傳入請求
    pub fn resolve_request(&self, request_id: &str, accept: bool) -> bool {
        let entry = self
            .shared
            .lock()
            .ok()
            .and_then(|g| g.pending.get(request_id).cloned());
        let Some(entry) = entry else {
            return false;
        };
        if let Ok(mut d) = entry.0.lock() {
            d.decision = Some(accept);
            entry.1.notify_all();
            return true;
        }
        false
    }

    /// 取得近期 LocalSend 收件紀錄
    pub fn recent_received(&self) -> Vec<LanReceivedItem> {
        self.shared
            .lock()
            .map(|g| g.received.clone())
            .unwrap_or_default()
    }

    /// 取出尚未由 UI 處理過的新收件事件（供自動複製剪貼簿與跳出通知）
    pub fn take_new_received(&self) -> Vec<LanReceivedItem> {
        self.shared
            .lock()
            .map(|mut g| std::mem::take(&mut g.unseen_received))
            .unwrap_or_default()
    }

    /// 更新區網顯示名稱（留空時自動回復 `Veyntic (<電腦名稱>)`，並立即重新廣播讓手機端更新）
    pub fn set_device_name(&self, device_name: String) {
        let alias = if device_name.trim().is_empty() {
            super::default_device_name()
        } else {
            device_name.trim().to_string()
        };
        let announce_payload = if let Ok(mut guard) = self.shared.lock() {
            guard.alias = alias;
            Some(
                build_info_json_value(
                    &guard.alias,
                    &guard.fingerprint,
                    guard.port,
                    &guard.protocol,
                    true,
                    true,
                )
                .to_string(),
            )
        } else {
            None
        };
        if let Some(payload) = announce_payload {
            if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
                let _ = sock.set_multicast_ttl_v4(4);
                let target = SocketAddr::from((LOCALSEND_MULTICAST_IP, LOCALSEND_DEFAULT_PORT));
                let _ = sock.send_to(payload.as_bytes(), target);
            }
        }
    }

    /// 更新收檔資料夾
    pub fn set_receive_dir(&self, dir: PathBuf) {
        if let Ok(mut guard) = self.shared.lock() {
            guard.receive_dir = dir;
        }
    }

    /// 設定收到 HEIC/HEIF 照片時是否自動轉為 JPG
    pub fn set_convert_heic_to_jpg(&self, enabled: bool) {
        if let Ok(mut guard) = self.shared.lock() {
            guard.convert_heic_to_jpg = enabled;
        }
    }

    /// #31 設定收檔時是否依副檔名自動分類子資料夾
    pub fn set_auto_classify_by_ext(&self, enabled: bool) {
        if let Ok(mut guard) = self.shared.lock() {
            guard.auto_classify_by_ext = enabled;
        }
    }

    /// 即時更新是否自動接受傳入的 LocalSend 檔案／文字請求
    pub fn set_auto_accept(&self, enabled: bool) {
        if let Ok(mut guard) = self.shared.lock() {
            guard.auto_accept = enabled;
        }
    }

    /// 主動發送多個本機檔案至目標 LocalSend v2 裝置（自動支援 HTTPS/HTTP 並採 64KB 串流寫入）
    pub fn send_files_to_peer(&self, peer: &LanPeer, file_paths: &[PathBuf]) -> Result<String, String> {
        if file_paths.is_empty() {
            return Err("未選取任何要傳送的檔案。".to_string());
        }
        let info = self.build_info_value(false, false);

        let mut files_map = serde_json::Map::new();
        let mut items = Vec::new();
        for (idx, path) in file_paths.iter().enumerate() {
            let meta = fs::metadata(path)
                .map_err(|e| format!("無法讀取檔案 {}：{}", path.display(), e))?;
            if !meta.is_file() {
                return Err(format!("僅支援傳送單一檔案，不支援資料夾：{}", path.display()));
            }
            if meta.len() >= u32::MAX as u64 {
                return Err(format!(
                    "檔案「{}」超過單檔 4GB 傳輸上限（WinHTTP Content-Length 限制）。",
                    path.display()
                ));
            }
            let id = format!("f{}", idx + 1);
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| format!("file_{}.bin", idx + 1));
            files_map.insert(
                id.clone(),
                json!({
                    "id": id,
                    "fileName": name,
                    "size": meta.len(),
                    "fileType": guess_mime_type(&name),
                }),
            );
            items.push((id, path.clone()));
        }

        let prepare_body = json!({
            "info": info,
            "files": Value::Object(files_map),
        })
        .to_string();

        let (status, body) = send_http_request(
            &peer.protocol,
            &peer.ip,
            peer.port,
            "POST",
            "/api/localsend/v2/prepare-upload",
            "application/json; charset=utf-8",
            prepare_body.as_bytes(),
        )?;

        if status == 204 {
            return Ok(format!("已透過 LocalSend 傳送至「{}」", peer.alias));
        }
        if status == 403 {
            return Err(format!("對方裝置「{}」已拒絕接收。", peer.alias));
        }
        if !(200..300).contains(&status) {
            let detail = body.trim();
            return if detail.is_empty() {
                Err(format!("LocalSend 準備傳檔失敗（HTTP {}）。", status))
            } else {
                let short: String = detail.chars().take(80).collect();
                Err(format!("LocalSend 準備傳檔失敗（HTTP {}：{}）。", status, short))
            };
        }

        let reply: Value =
            serde_json::from_str(&body).map_err(|e| format!("解析 LocalSend 回應失敗：{}", e))?;
        let session_id = reply
            .get("sessionId")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "LocalSend 未回傳有效的 sessionId。".to_string())?;
        let tokens = reply
            .get("files")
            .and_then(|v| v.as_object())
            .ok_or_else(|| "LocalSend 未回傳檔案上傳憑證。".to_string())?;

        let mut uploaded = 0usize;
        for (id, path) in items {
            let Some(file_tok) = tokens.get(&id).and_then(|v| v.as_str()) else {
                continue;
            };
            let target_path = format!(
                "/api/localsend/v2/upload?sessionId={}&fileId={}&token={}",
                url_encode(session_id),
                url_encode(&id),
                url_encode(file_tok)
            );
            let (up_status, _) = send_http_file_stream(
                &peer.protocol,
                &peer.ip,
                peer.port,
                &target_path,
                "application/octet-stream",
                &path,
            )?;
            if !(200..300).contains(&up_status) {
                return Err(format!("傳送檔案至 LocalSend 失敗（HTTP {}）。", up_status));
            }
            uploaded += 1;
        }

        if uploaded == 0 {
            return Err(format!("對方裝置「{}」未接受任何檔案。", peer.alias));
        }

        Ok(format!(
            "已透過 LocalSend 傳送 {} 個檔案至「{}」",
            uploaded, peer.alias
        ))
    }

    /// 主動發送純文字訊息至目標 LocalSend v2 裝置
    pub fn send_text_to_peer(&self, peer: &LanPeer, text: &str) -> Result<String, String> {
        if text.trim().is_empty() {
            return Err("傳送文字不可為空。".to_string());
        }
        let info = self.build_info_value(false, false);
        let payload = text.as_bytes();
        let prepare_body = json!({
            "info": info,
            "files": {
                "m1": {
                    "id": "m1",
                    "fileName": "message.txt",
                    "size": payload.len(),
                    "fileType": "text/plain",
                    "preview": text,
                }
            }
        })
        .to_string();

        let (status, body) = send_http_request(
            &peer.protocol,
            &peer.ip,
            peer.port,
            "POST",
            "/api/localsend/v2/prepare-upload",
            "application/json; charset=utf-8",
            prepare_body.as_bytes(),
        )?;

        if status == 204 {
            return Ok(format!("已傳送文字至「{}」", peer.alias));
        }
        if status == 403 {
            return Err(format!("對方裝置「{}」已拒絕接收。", peer.alias));
        }
        if !(200..300).contains(&status) {
            let detail = body.trim();
            return if detail.is_empty() {
                Err(format!("LocalSend 文字傳送失敗（HTTP {}）。", status))
            } else {
                let short: String = detail.chars().take(80).collect();
                Err(format!("LocalSend 文字傳送失敗（HTTP {}：{}）。", status, short))
            };
        }

        let reply: Value = serde_json::from_str(&body)
            .map_err(|e| format!("解析 LocalSend 文字回應失敗：{}", e))?;
        let Some(sid) = reply.get("sessionId").and_then(|v| v.as_str()) else {
            return Err("對方裝置未回傳有效的 sessionId。".to_string());
        };
        let Some(tok) = reply
            .get("files")
            .and_then(|f| f.get("m1"))
            .and_then(|v| v.as_str())
        else {
            return Err(format!("對方裝置「{}」未接受文字訊息。", peer.alias));
        };
        let path = format!(
            "/api/localsend/v2/upload?sessionId={}&fileId=m1&token={}",
            url_encode(sid),
            url_encode(tok)
        );
        let (up_status, _) = send_http_request(
            &peer.protocol,
            &peer.ip,
            peer.port,
            "POST",
            &path,
            "text/plain; charset=utf-8",
            payload,
        )?;
        if !(200..300).contains(&up_status) {
            return Err(format!("傳送文字至 LocalSend 失敗（HTTP {}）。", up_status));
        }
        Ok(format!("已傳送文字至「{}」", peer.alias))
    }

    /// 立即停止 LocalSend 服務並等待所有執行緒結束
    pub fn stop(&self) {
        self.running.store(false, Ordering::Relaxed);
        // 喚醒所有等待決策的傳入連線，避免阻塞關閉
        if let Ok(guard) = self.shared.lock() {
            for entry in guard.pending.values() {
                if let Ok(mut d) = entry.0.lock() {
                    if d.decision.is_none() {
                        d.decision = Some(false);
                    }
                    entry.1.notify_all();
                }
            }
        }
        let joined = self
            .handles
            .lock()
            .map(|mut h| std::mem::take(&mut *h))
            .unwrap_or_default();
        for h in joined {
            let _ = h.join();
        }
    }

    fn build_info_value(&self, include_announce: bool, announce_val: bool) -> Value {
        let guard = self.shared.lock().ok();
        let (alias, fp, port, proto) = guard
            .map(|g| {
                (
                    g.alias.clone(),
                    g.fingerprint.clone(),
                    g.port,
                    g.protocol.clone(),
                )
            })
            .unwrap_or_else(|| {
                (
                    super::default_device_name(),
                    self.fingerprint.clone(),
                    self.port,
                    "http".to_string(),
                )
            });
        build_info_json_value(&alias, &fp, port, &proto, include_announce, announce_val)
    }
}

impl Drop for LocalSendService {
    fn drop(&mut self) {
        self.stop();
    }
}

fn build_info_json_value(
    alias: &str,
    fingerprint: &str,
    port: u16,
    protocol: &str,
    include_announce: bool,
    announce_val: bool,
) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("alias".to_string(), json!(alias));
    obj.insert("version".to_string(), json!(LOCALSEND_PROTOCOL_VERSION));
    obj.insert("deviceModel".to_string(), json!("Windows"));
    obj.insert("deviceType".to_string(), json!("desktop"));
    obj.insert("fingerprint".to_string(), json!(fingerprint));
    obj.insert("port".to_string(), json!(port));
    obj.insert("protocol".to_string(), json!(protocol));
    obj.insert("download".to_string(), json!(false));
    if include_announce {
        obj.insert("announce".to_string(), json!(announce_val));
    }
    Value::Object(obj)
}

fn bind_localsend_tcp(preferred_port: u16) -> Result<TcpListener, String> {
    if preferred_port == 0 {
        return TcpListener::bind(("0.0.0.0", 0))
            .map_err(|e| format!("無法綁定 LocalSend 隨機埠：{}", e));
    }
    for offset in 0..=5u16 {
        if let Some(p) = preferred_port.checked_add(offset) {
            if let Ok(listener) = TcpListener::bind(("0.0.0.0", p)) {
                return Ok(listener);
            }
        }
    }
    TcpListener::bind(("0.0.0.0", 0))
        .map_err(|e| format!("無法啟動 LocalSend TCP 監聽：{}", e))
}

fn generate_local_fingerprint(device_name: &str) -> String {
    let mut random_bytes = [0u8; 32];
    let ok = unsafe {
        use windows::Win32::Security::Cryptography::{
            BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        };
        BCryptGenRandom(None, &mut random_bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG).is_ok()
    };
    if !ok {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seed = format!("veyntic-ls-{}-{}-{}", device_name, std::process::id(), nanos);
        for (i, b) in seed.bytes().enumerate() {
            random_bytes[i % 32] ^= b.wrapping_add((i as u8).wrapping_mul(31));
        }
    }
    let mut hex = String::with_capacity(64);
    for b in random_bytes {
        hex.push_str(&format!("{:02x}", b));
    }
    hex
}

fn bind_udp_multicast_reuse(port: u16) -> std::io::Result<UdpSocket> {
    use std::os::windows::io::FromRawSocket;
    #[repr(C)]
    struct SockAddrIn {
        sin_family: u16,
        sin_port: u16,
        sin_addr: [u8; 4],
        sin_zero: [u8; 8],
    }
    #[link(name = "ws2_32")]
    extern "system" {
        fn socket(af: i32, kind: i32, protocol: i32) -> usize;
        fn setsockopt(s: usize, level: i32, optname: i32, optval: *const u8, optlen: i32) -> i32;
        fn bind(s: usize, name: *const SockAddrIn, namelen: i32) -> i32;
        fn closesocket(s: usize) -> i32;
    }
    // 先確保 Winsock 已由標準庫初始化
    let _wsa = UdpSocket::bind("0.0.0.0:0")?;
    unsafe {
        let s = socket(2 /* AF_INET */, 2 /* SOCK_DGRAM */, 17 /* IPPROTO_UDP */);
        if s == usize::MAX {
            return Err(std::io::Error::last_os_error());
        }
        let one: i32 = 1;
        let _ = setsockopt(
            s,
            0xFFFF, // SOL_SOCKET
            0x0004, // SO_REUSEADDR
            &one as *const i32 as *const u8,
            std::mem::size_of::<i32>() as i32,
        );
        let addr = SockAddrIn {
            sin_family: 2,
            sin_port: port.to_be(),
            sin_addr: [0, 0, 0, 0],
            sin_zero: [0; 8],
        };
        if bind(s, &addr, std::mem::size_of::<SockAddrIn>() as i32) != 0 {
            let err = std::io::Error::last_os_error();
            closesocket(s);
            return Err(err);
        }
        Ok(UdpSocket::from_raw_socket(s as std::os::windows::io::RawSocket))
    }
}

fn set_multicast_interface(sock: &UdpSocket, iface_ip: Ipv4Addr) {
    use std::os::windows::io::AsRawSocket;
    #[link(name = "ws2_32")]
    extern "system" {
        fn setsockopt(s: usize, level: i32, optname: i32, optval: *const u8, optlen: i32) -> i32;
    }
    let octets = iface_ip.octets();
    unsafe {
        let _ = setsockopt(
            sock.as_raw_socket() as usize,
            0, // IPPROTO_IP
            9, // IP_MULTICAST_IF
            octets.as_ptr(),
            4,
        );
    }
}

fn run_udp_multicast_listener(running: Arc<AtomicBool>, shared: Arc<Mutex<LocalSendShared>>) {
    let Ok(sock) = bind_udp_multicast_reuse(LOCALSEND_DEFAULT_PORT) else {
        return;
    };
    let ifaces = list_local_rfc1918_ipv4s();
    if ifaces.is_empty() {
        let _ = sock.join_multicast_v4(&LOCALSEND_MULTICAST_IP, &Ipv4Addr::UNSPECIFIED);
    } else {
        for iface in &ifaces {
            let _ = sock.join_multicast_v4(&LOCALSEND_MULTICAST_IP, iface);
        }
    }
    let _ = sock.set_read_timeout(Some(Duration::from_millis(350)));

    let mut reg_throttle: HashMap<String, Instant> = HashMap::new();
    let active_regs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut buf = [0u8; 8192];
    while running.load(Ordering::Relaxed) {
        match sock.recv_from(&mut buf) {
            Ok((n, src)) => {
                if !is_rfc1918_or_loopback(src.ip()) {
                    continue;
                }
                let src_ip = src.ip().to_string();
                let text = String::from_utf8_lossy(&buf[..n]);
                if let Some((peer, is_announce)) =
                    parse_and_register_peer(&text, &src_ip, &shared)
                {
                    if is_announce {
                        let now = Instant::now();
                        if reg_throttle.len() > 128 {
                            reg_throttle.retain(|_, t| now.duration_since(*t) < Duration::from_secs(10));
                        }
                        if reg_throttle
                            .get(&src_ip)
                            .is_some_and(|t| now.duration_since(*t) < Duration::from_secs(10))
                        {
                            continue;
                        }
                        if active_regs.load(Ordering::Relaxed) >= MAX_CONCURRENT_REG_THREADS {
                            continue;
                        }
                        reg_throttle.insert(src_ip, now);

                        let body = shared
                            .lock()
                            .ok()
                            .map(|g| {
                                build_info_json_value(
                                    &g.alias,
                                    &g.fingerprint,
                                    g.port,
                                    &g.protocol,
                                    false,
                                    false,
                                )
                                .to_string()
                            })
                            .unwrap_or_default();
                        if !body.is_empty() {
                            active_regs.fetch_add(1, Ordering::Relaxed);
                            let reg_guard_count = Arc::clone(&active_regs);
                            // 派發至獨立短生命執行緒回報 /register，避免阻塞 UDP 監聽迴圈導致 stop() 卡死
                            let protocol = peer.protocol.clone();
                            let ip = peer.ip.clone();
                            let port = peer.port;
                            let spawned = thread::Builder::new()
                                .name("localsend-reg".to_string())
                                .spawn(move || {
                                    struct RegGuard(Arc<std::sync::atomic::AtomicUsize>);
                                    impl Drop for RegGuard {
                                        fn drop(&mut self) {
                                            self.0.fetch_sub(1, Ordering::Relaxed);
                                        }
                                    }
                                    let _guard = RegGuard(reg_guard_count);
                                    let _ = send_http_request(
                                        &protocol,
                                        &ip,
                                        port,
                                        "POST",
                                        "/api/localsend/v2/register",
                                        "application/json; charset=utf-8",
                                        body.as_bytes(),
                                    );
                                });
                            if spawned.is_err() {
                                active_regs.fetch_sub(1, Ordering::Relaxed);
                            }
                        }
                    }
                }
            }
            Err(_) => {}
        }
    }
}

fn run_udp_announce_loop(running: Arc<AtomicBool>, shared: Arc<Mutex<LocalSendShared>>) {
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else {
        return;
    };
    let _ = sock.set_multicast_ttl_v4(4);
    let target = SocketAddr::from((LOCALSEND_MULTICAST_IP, LOCALSEND_DEFAULT_PORT));

    let mut ticks = 0u32;
    while running.load(Ordering::Relaxed) {
        if ticks % 22 == 0 {
            if let Ok(mut guard) = shared.lock() {
                let payload = build_info_json_value(
                    &guard.alias,
                    &guard.fingerprint,
                    guard.port,
                    &guard.protocol,
                    true,
                    true,
                )
                .to_string();
                let ifaces = list_local_rfc1918_ipv4s();
                if ifaces.is_empty() {
                    let _ = sock.send_to(payload.as_bytes(), target);
                } else {
                    for iface in ifaces {
                        set_multicast_interface(&sock, iface);
                        let _ = sock.send_to(payload.as_bytes(), target);
                    }
                }

                // 清理逾 30 分鐘的過期接收會話
                let now = Instant::now();
                guard
                    .sessions
                    .retain(|_, s| now.duration_since(s.created) < Duration::from_secs(1800));
            }
        }
        ticks = ticks.wrapping_add(1);
        thread::sleep(Duration::from_millis(250));
    }
}

/// 解析 LocalSend 裝置廣播／註冊 JSON 並寫入線上裝置表
pub fn parse_peer_json(json_text: &str, remote_ip: &str, local_fp: &str) -> Option<(LanPeer, bool)> {
    let ip_parsed: std::net::IpAddr = remote_ip.parse().ok()?;
    if !is_rfc1918_or_loopback(ip_parsed) {
        return None;
    }
    let v: Value = serde_json::from_str(json_text).ok()?;
    let fp = v.get("fingerprint")?.as_str()?.trim().to_string();
    let alias = v.get("alias")?.as_str()?.trim().to_string();
    if fp.is_empty() || alias.is_empty() || fp.eq_ignore_ascii_case(local_fp) {
        return None;
    }
    let port = match v.get("port").and_then(|p| p.as_u64()) {
        Some(p) => u16::try_from(p).ok().filter(|&n| n > 0)?,
        None => LOCALSEND_DEFAULT_PORT,
    };
    let protocol = match v.get("protocol").and_then(|s| s.as_str()) {
        Some(p) if p.eq_ignore_ascii_case("http") => "http".to_string(),
        _ => "https".to_string(),
    };
    let device_model = v
        .get("deviceModel")
        .and_then(|s| s.as_str())
        .unwrap_or("Unknown")
        .to_string();
    let device_type = v
        .get("deviceType")
        .and_then(|s| s.as_str())
        .unwrap_or("desktop")
        .to_string();
    let announce = v
        .get("announce")
        .or_else(|| v.get("announcement"))
        .and_then(|b| b.as_bool())
        .unwrap_or(false);

    Some((
        LanPeer {
            fingerprint: fp,
            alias,
            device_model,
            device_type,
            ip: remote_ip.to_string(),
            port,
            protocol,
            last_seen: Some(Instant::now()),
        },
        announce,
    ))
}

fn parse_and_register_peer(
    json_text: &str,
    remote_ip: &str,
    shared: &Arc<Mutex<LocalSendShared>>,
) -> Option<(LanPeer, bool)> {
    let mut guard = shared.lock().ok()?;
    let (peer, announce) = parse_peer_json(json_text, remote_ip, &guard.fingerprint)?;
    guard.peers.insert(peer.fingerprint.clone(), peer.clone());
    Some((peer, announce))
}

fn handle_tcp_client(
    mut stream: TcpStream,
    addr: SocketAddr,
    shared: &Arc<Mutex<LocalSendShared>>,
) -> std::io::Result<()> {
    if !is_rfc1918_or_loopback(addr.ip()) {
        return write_http_json(&mut stream, "403 Forbidden", r#"{"message":"LAN only"}"#);
    }

    // 讀取 HTTP 標頭
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let mut header_end = None;
    while buf.len() < 64 * 1024 {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            break;
        }
        // 首 byte 0x16 表示 TLS ClientHello（目前伺服器採純 HTTP 宣告，直接友善關閉）
        if buf.is_empty() && tmp[0] == 0x16 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = Some(pos);
            break;
        }
    }
    let Some(end_idx) = header_end else {
        return Ok(());
    };

    let head = String::from_utf8_lossy(&buf[..end_idx]);
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let raw_target = parts.next().unwrap_or("/");
    let (path, raw_query) = raw_target.split_once('?').unwrap_or((raw_target, ""));
    let path = path.trim_end_matches('/');

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let leftover = &buf[end_idx + 4..];
    let content_len = headers
        .get("content-length")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    let is_chunked = headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let query = parse_simple_query(raw_query);

    if method == "GET" && (path == "/api/localsend/v2/info" || path == "/api/localsend/v1/info") {
        let json = shared
            .lock()
            .ok()
            .map(|g| {
                build_info_json_value(&g.alias, &g.fingerprint, g.port, &g.protocol, false, false)
                    .to_string()
            })
            .unwrap_or_else(|| "{}".to_string());
        return write_http_json(&mut stream, "200 OK", &json);
    }

    if method == "POST"
        && (path == "/api/localsend/v2/register" || path == "/api/localsend/v1/register")
    {
        let Ok(body) = read_body_bytes(&mut stream, leftover, content_len, is_chunked, 64 * 1024)
        else {
            return write_http_json(&mut stream, "400 Bad Request", r#"{"message":"Invalid body"}"#);
        };
        let text = String::from_utf8_lossy(&body);
        let _ = parse_and_register_peer(&text, &addr.ip().to_string(), shared);
        let json = shared
            .lock()
            .ok()
            .map(|g| {
                build_info_json_value(&g.alias, &g.fingerprint, g.port, &g.protocol, false, false)
                    .to_string()
            })
            .unwrap_or_else(|| "{}".to_string());
        return write_http_json(&mut stream, "200 OK", &json);
    }

    if method == "POST" && path == "/api/localsend/v2/prepare-upload" {
        return handle_prepare_upload(
            &mut stream,
            &addr.ip().to_string(),
            leftover,
            content_len,
            is_chunked,
            shared,
        );
    }

    if method == "POST" && path == "/api/localsend/v2/upload" {
        return handle_upload(&mut stream, &query, leftover, content_len, is_chunked, shared);
    }

    if method == "POST" && path == "/api/localsend/v2/cancel" {
        if let Some(sid) = query.get("sessionId") {
            if let Ok(mut guard) = shared.lock() {
                guard.sessions.remove(sid);
            }
        }
        return stream
            .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    }

    write_http_json(&mut stream, "404 Not Found", r#"{"message":"Not Found"}"#)
}

/// 判斷 LocalSend 傳入項目是否為純文字訊息（相容 text/plain、text/plain; charset=utf-8、text、txt 與附 preview 的 .txt）
fn is_localsend_text_type(file_type: &str, file_name: &str, has_preview: bool) -> bool {
    let ft = file_type.trim().to_ascii_lowercase();
    if ft == "text" || ft == "txt" || ft == "text/plain" || ft.starts_with("text/plain;") {
        return true;
    }
    has_preview && file_name.trim().to_ascii_lowercase().ends_with(".txt")
}

fn handle_prepare_upload(
    stream: &mut TcpStream,
    remote_ip: &str,
    leftover: &[u8],
    content_len: u64,
    is_chunked: bool,
    shared: &Arc<Mutex<LocalSendShared>>,
) -> std::io::Result<()> {
    let Ok(body) = read_body_bytes(stream, leftover, content_len, is_chunked, 512 * 1024) else {
        return write_http_json(stream, "400 Bad Request", r#"{"message":"Invalid body"}"#);
    };
    let Ok(root) = serde_json::from_slice::<Value>(&body) else {
        return write_http_json(stream, "400 Bad Request", r#"{"message":"Invalid JSON"}"#);
    };
    let Some(files_obj) = root.get("files").and_then(|v| v.as_object()) else {
        return write_http_json(stream, "400 Bad Request", r#"{"message":"No files"}"#);
    };
    if files_obj.is_empty() {
        return write_http_json(stream, "400 Bad Request", r#"{"message":"No files"}"#);
    }

    let sender_alias = root
        .get("info")
        .and_then(|i| i.get("alias"))
        .and_then(|s| s.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(remote_ip)
        .to_string();

    let mut descriptors = Vec::new();
    let mut total_size = 0u64;
    for (k, val) in files_obj {
        let Some(fd) = val.as_object() else {
            continue;
        };
        let id = fd
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or(k)
            .to_string();
        let file_name = fd
            .get("fileName")
            .and_then(|v| v.as_str())
            .unwrap_or(&id)
            .to_string();
        let size = fd.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        let file_type = fd
            .get("fileType")
            .and_then(|v| v.as_str())
            .unwrap_or("application/octet-stream")
            .to_string();
        let preview = fd
            .get("preview")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        total_size = total_size.saturating_add(size);
        descriptors.push(ReceiveFileDesc {
            id,
            file_name,
            size,
            file_type,
            preview,
            token: random_token(),
            received: false,
            receiving: false,
        });
    }

    if descriptors.is_empty() {
        return write_http_json(stream, "400 Bad Request", r#"{"message":"No valid files"}"#);
    }

    // 確認是否自動接受，否則推入待確認佇列並等待 UI 呼叫 resolve_request（最多 60 秒）
    let auto_accept = shared.lock().map(|g| g.auto_accept).unwrap_or(false);
    let accepted = if auto_accept {
        true
    } else {
        let req_id = random_token();
        let summary = if descriptors.len() == 1 {
            let d = &descriptors[0];
            if is_localsend_text_type(&d.file_type, &d.file_name, d.preview.is_some()) {
                if let Some(ref p) = d.preview {
                    format!("文字：{}", p.trim().chars().take(40).collect::<String>())
                } else {
                    d.file_name.clone()
                }
            } else {
                d.file_name.clone()
            }
        } else {
            format!("{} 等共 {} 個項目", descriptors[0].file_name, descriptors.len())
        };
        let pair = Arc::new((
            Mutex::new(PendingDecision {
                request: PendingTransferRequest {
                    request_id: req_id.clone(),
                    sender_alias: sender_alias.clone(),
                    sender_ip: remote_ip.to_string(),
                    file_count: descriptors.len(),
                    total_bytes: total_size,
                    summary,
                },
                decision: None,
            }),
            Condvar::new(),
        ));
        if let Ok(mut guard) = shared.lock() {
            guard.pending.insert(req_id.clone(), Arc::clone(&pair));
        }

        let (lock, cvar) = &*pair;
        let decision = if let Ok(mut d) = lock.lock() {
            let deadline = Instant::now() + Duration::from_secs(60);
            while d.decision.is_none() {
                let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                let (next_d, timeout) = cvar
                    .wait_timeout(d, rem)
                    .unwrap_or_else(|e| e.into_inner());
                d = next_d;
                if timeout.timed_out() {
                    break;
                }
            }
            d.decision.unwrap_or(false)
        } else {
            false
        };

        if let Ok(mut guard) = shared.lock() {
            guard.pending.remove(&req_id);
        }
        decision
    };

    if !accepted {
        return write_http_json(stream, "403 Forbidden", r#"{"message":"Rejected"}"#);
    }

    // 短純文字特例：preview 即完整內容，直接收下回 204（相容 text/plain、text/plain; charset=utf-8、text、txt）
    if descriptors.len() == 1
        && is_localsend_text_type(
            &descriptors[0].file_type,
            &descriptors[0].file_name,
            descriptors[0].preview.is_some(),
        )
    {
        if let Some(ref preview) = descriptors[0].preview {
            if preview.len() as u64 == descriptors[0].size || descriptors[0].size == 0 {
                if let Ok(mut guard) = shared.lock() {
                    let item = LanReceivedItem {
                        sender: sender_alias,
                        kind: "text".to_string(),
                        summary: preview.trim().chars().take(60).collect(),
                        saved_path: None,
                        text_content: Some(preview.clone()),
                    };
                    guard.unseen_received.push(item.clone());
                    guard.received.insert(0, item);
                    guard.received.truncate(20);
                }
                return stream.write_all(
                    b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        }
    }

    let session_id = random_token();
    let mut token_map = serde_json::Map::new();
    let mut files_map = HashMap::new();
    for d in descriptors {
        token_map.insert(d.id.clone(), json!(d.token));
        files_map.insert(d.id.clone(), d);
    }

    if let Ok(mut guard) = shared.lock() {
        guard.sessions.insert(
            session_id.clone(),
            ReceiveSession {
                sender_alias,
                created: Instant::now(),
                files: files_map,
            },
        );
    }

    let resp = json!({
        "sessionId": session_id,
        "files": Value::Object(token_map),
    })
    .to_string();
    write_http_json(stream, "200 OK", &resp)
}

/// 嚴格解碼 HTTP/1.1 `Transfer-Encoding: chunked` 串流並寫入目標（相容官方 iOS／Android LocalSend 與 Web Drop 分塊上傳）。
/// 若遇無效 hex 長度或尚未收到結尾 `0\r\n` 即提早 EOF，一律回傳 `Err`。
pub(crate) fn decode_chunked_to_writer<R: Read, W: Write>(
    stream: &mut R,
    leftover: &[u8],
    writer: &mut W,
) -> std::io::Result<u64> {
    let mut buf: Vec<u8> = leftover.to_vec();
    let mut tmp = [0u8; 65536];
    let mut total = 0u64;

    let read_more = |stream: &mut R, buf: &mut Vec<u8>, tmp: &mut [u8; 65536]| -> std::io::Result<bool> {
        let n = stream.read(tmp)?;
        if n == 0 {
            return Ok(false);
        }
        buf.extend_from_slice(&tmp[..n]);
        Ok(true)
    };

    loop {
        // 尋找區塊大小行結尾 \r\n
        let line_end = loop {
            if let Some(pos) = buf.windows(2).position(|w| w == b"\r\n") {
                break pos;
            }
            if buf.len() > 8192 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "chunked 區塊長度標頭過長",
                ));
            }
            if !read_more(stream, &mut buf, &mut tmp)? {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "chunked 串流未見結尾區塊即提早中斷",
                ));
            }
        };
        let size_line = String::from_utf8_lossy(&buf[..line_end]);
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        if hex_part.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "chunked 區塊長度為空",
            ));
        }
        let chunk_size = usize::from_str_radix(hex_part, 16).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "無效的 chunked 十六進位長度")
        })?;
        buf.drain(..line_end + 2);

        if chunk_size == 0 {
            // 依 RFC 9112 消耗結尾空行或 optional trailer headers，避免關閉 socket 時觸發 TCP RST
            let mut consumed = 0usize;
            while consumed < 4096 {
                if buf.starts_with(b"\r\n") {
                    break;
                }
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let _ = pos;
                    break;
                }
                match read_more(stream, &mut buf, &mut tmp) {
                    Ok(true) => consumed = buf.len(),
                    Ok(false) | Err(_) => break,
                }
            }
            break;
        }

        // 讀取並寫入精確 chunk_size 位元組
        let mut remaining = chunk_size;
        while remaining > 0 {
            if buf.is_empty() && !read_more(stream, &mut buf, &mut tmp)? {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "chunked 區塊內容提早中斷",
                ));
            }
            let take = remaining.min(buf.len());
            writer.write_all(&buf[..take])?;
            buf.drain(..take);
            remaining -= take;
            total += take as u64;
        }

        // 嚴格驗證並略過每個 chunk 尾端的 \r\n
        while buf.len() < 2 {
            if !read_more(stream, &mut buf, &mut tmp)? {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "chunked 區塊結尾 CRLF 提早中斷",
                ));
            }
        }
        if &buf[..2] != b"\r\n" {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "chunked 區塊結尾格式錯誤（缺少 CRLF）",
            ));
        }
        buf.drain(..2);
    }

    Ok(total)
}

/// 確保收檔過程中若發生任何錯誤或提早返回，都會將 `receiving` 旗標重設為 `false`
struct ReceivingGuard<'a> {
    shared: &'a Arc<Mutex<LocalSendShared>>,
    session_id: String,
    file_id: String,
    active: bool,
}

impl<'a> Drop for ReceivingGuard<'a> {
    fn drop(&mut self) {
        if self.active {
            if let Ok(mut guard) = self.shared.lock() {
                if let Some(sess) = guard.sessions.get_mut(&self.session_id) {
                    if let Some(f) = sess.files.get_mut(&self.file_id) {
                        f.receiving = false;
                    }
                }
            }
        }
    }
}

fn handle_upload(
    stream: &mut TcpStream,
    query: &HashMap<String, String>,
    leftover: &[u8],
    content_len: u64,
    is_chunked: bool,
    shared: &Arc<Mutex<LocalSendShared>>,
) -> std::io::Result<()> {
    let session_id = query.get("sessionId").cloned().unwrap_or_default();
    let file_id = query.get("fileId").cloned().unwrap_or_default();
    let file_token = query.get("token").cloned().unwrap_or_default();

    let (sender_alias, desc, base_receive_dir, convert_heic, auto_classify) = {
        let Ok(mut guard) = shared.lock() else {
            return write_http_json(stream, "500 Internal Server Error", r#"{"message":"Lock"}"#);
        };
        let receive_dir = guard.receive_dir.clone();
        let convert_heic = guard.convert_heic_to_jpg;
        let auto_classify = guard.auto_classify_by_ext;
        let Some(sess) = guard.sessions.get_mut(&session_id) else {
            return write_http_json(stream, "403 Forbidden", r#"{"message":"Invalid session"}"#);
        };
        let sender_alias = sess.sender_alias.clone();
        let Some(desc) = sess.files.get_mut(&file_id) else {
            return write_http_json(stream, "403 Forbidden", r#"{"message":"Invalid file"}"#);
        };
        if desc.token != file_token {
            return write_http_json(stream, "403 Forbidden", r#"{"message":"Invalid token"}"#);
        }
        if desc.received || desc.receiving {
            return write_http_json(
                stream,
                "409 Conflict",
                r#"{"message":"Already received or in progress"}"#,
            );
        }
        // 鎖內立即標記接收中，消除並行重複上傳的 TOCTOU 競態
        desc.receiving = true;
        (sender_alias, desc.clone(), receive_dir, convert_heic, auto_classify)
    };
    let receive_dir = super::resolve_classified_dir(&base_receive_dir, &desc.file_name, auto_classify);

    let mut recv_guard = ReceivingGuard {
        shared,
        session_id: session_id.clone(),
        file_id: file_id.clone(),
        active: true,
    };

    let is_text_message = is_localsend_text_type(&desc.file_type, &desc.file_name, desc.preview.is_some())
        && (desc.preview.is_some() || desc.file_name.eq_ignore_ascii_case("message.txt"));
    let upload_limit = if is_text_message {
        MAX_LOCALSEND_TEXT_BYTES
    } else {
        MAX_LOCALSEND_UPLOAD_BYTES
    };
    if desc.size > upload_limit || (!is_chunked && content_len > upload_limit) {
        return write_http_json(
            stream,
            "413 Payload Too Large",
            r#"{"message":"File exceeds maximum allowed size"}"#,
        );
    }
    if !is_chunked && content_len > 0 && desc.size > 0 && content_len != desc.size {
        return write_http_json(
            stream,
            "400 Bad Request",
            r#"{"message":"Content-Length does not match declared file size"}"#,
        );
    }

    let _ = fs::create_dir_all(&receive_dir);
    let (dest_path, mut file) = create_unique_incoming_file(&receive_dir, &desc.file_name)?;

    struct BoundedFileWriter<'a> {
        file: &'a mut File,
        written: u64,
        limit: u64,
        exceeded: bool,
    }
    impl<'a> Write for BoundedFileWriter<'a> {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            let next = self.written.saturating_add(data.len() as u64);
            if next > self.limit {
                self.exceeded = true;
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "上傳超過大小上限",
                ));
            }
            let n = self.file.write(data)?;
            self.written += n as u64;
            Ok(n)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.file.flush()
        }
    }

    let mut exceeded_limit = false;
    let mut written_total = 0u64;
    let transfer_ok: Result<(), ()> = if is_chunked {
        let cap = if desc.size > 0 {
            desc.size.min(upload_limit)
        } else {
            upload_limit
        };
        let mut bounded = BoundedFileWriter {
            file: &mut file,
            written: 0,
            limit: cap,
            exceeded: false,
        };
        let res = decode_chunked_to_writer(stream, leftover, &mut bounded);
        exceeded_limit = bounded.exceeded;
        match res {
            Ok(n) => {
                written_total = n;
                if desc.size > 0 && n != desc.size {
                    Err(())
                } else {
                    Ok(())
                }
            }
            Err(_) => Err(()),
        }
    } else {
        let expected = if content_len > 0 { content_len } else { desc.size };
        let mut written = 0u64;
        let mut io_ok = true;
        if !leftover.is_empty() {
            let take = if expected > 0 {
                (leftover.len() as u64).min(expected) as usize
            } else {
                leftover.len()
            };
            if file.write_all(&leftover[..take]).is_err() {
                io_ok = false;
            } else {
                written += take as u64;
            }
        }

        let mut buf = [0u8; 65536];
        while io_ok && expected > written {
            let want = ((expected - written) as usize).min(buf.len());
            match stream.read(&mut buf[..want]) {
                Ok(0) => break,
                Ok(n) => {
                    if file.write_all(&buf[..n]).is_err() {
                        io_ok = false;
                        break;
                    }
                    written += n as u64;
                }
                Err(_) => {
                    io_ok = false;
                    break;
                }
            }
        }

        written_total = written;
        if io_ok && (expected == 0 || written == expected) && (desc.size == 0 || written == desc.size) {
            Ok(())
        } else {
            Err(())
        }
    };

    let flush_ok = transfer_ok.is_ok() && file.flush().is_ok();
    drop(file);

    if !flush_ok {
        // 傳輸不完整、超過上限或解碼失敗：立即刪除殘檔，不標記 received、不推送收件事件
        let _ = fs::remove_file(&dest_path);
        if exceeded_limit {
            return write_http_json(
                stream,
                "413 Payload Too Large",
                r#"{"message":"Upload exceeds maximum allowed size"}"#,
            );
        }
        return write_http_json(
            stream,
            "400 Bad Request",
            r#"{"message":"Incomplete or corrupted upload"}"#,
        );
    }

    // 若為 LocalSend 純文字訊息（帶 preview 或 message.txt），直接讀取文字交由剪貼簿自動複製
    let received_item = if is_text_message {
        let text = if written_total <= MAX_LOCALSEND_TEXT_BYTES {
            fs::read_to_string(&dest_path)
                .ok()
                .unwrap_or_else(|| desc.preview.clone().unwrap_or_default())
        } else {
            desc.preview.clone().unwrap_or_default()
        };
        let _ = fs::remove_file(&dest_path);
        LanReceivedItem {
            sender: sender_alias,
            kind: "text".to_string(),
            summary: text.trim().chars().take(60).collect(),
            saved_path: None,
            text_content: Some(text),
        }
    } else {
        // 若手機透過 LocalSend 傳送 HEIC / HEIF 照片，依設定自動轉成通用 JPG（保留正確直橫方向）
        let (final_path, _) = super::image_convert::maybe_convert_incoming_heic_to_jpg(
            dest_path,
            &receive_dir,
            convert_heic,
        );

        let file_name = final_path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| desc.file_name.clone());

        LanReceivedItem {
            sender: sender_alias,
            kind: "file".to_string(),
            summary: file_name,
            saved_path: Some(final_path),
            text_content: None,
        }
    };

    if let Ok(mut guard) = shared.lock() {
        if let Some(sess) = guard.sessions.get_mut(&session_id) {
            if let Some(f) = sess.files.get_mut(&file_id) {
                f.received = true;
                f.receiving = false;
            }
            if sess.files.values().all(|f| f.received) {
                guard.sessions.remove(&session_id);
            }
        }
        guard.unseen_received.push(received_item.clone());
        guard.received.insert(0, received_item);
        guard.received.truncate(20);
    }
    recv_guard.active = false;

    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
}

/// 透過 Windows 原生 WinHTTP 以 64KB 串流方式上傳本機檔案，避免將大型檔案整份載入記憶體
fn send_http_file_stream(
    scheme: &str,
    host: &str,
    port: u16,
    path: &str,
    content_type: &str,
    file_path: &Path,
) -> Result<(u16, String), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::GetLastError;
    use windows::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
        WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts, WinHttpWriteData,
        SECURITY_FLAG_IGNORE_CERT_CN_INVALID, SECURITY_FLAG_IGNORE_CERT_DATE_INVALID,
        SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE, SECURITY_FLAG_IGNORE_UNKNOWN_CA,
        WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2,
        WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3, WINHTTP_OPEN_REQUEST_FLAGS,
        WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_OPTION_SECURITY_FLAGS, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_STATUS_CODE,
    };

    let mut file =
        File::open(file_path).map_err(|e| format!("開啟傳送檔案 {} 失敗：{}", file_path.display(), e))?;
    let file_len = file
        .metadata()
        .map_err(|e| format!("讀取檔案大小 {} 失敗：{}", file_path.display(), e))?
        .len();
    if file_len > u32::MAX as u64 {
        return Err(format!(
            "檔案「{}」超過單檔 4GB 傳輸上限（WinHTTP Content-Length 限制）。",
            file_path.display()
        ));
    }
    let total_len = file_len as u32;

    let is_https = scheme.eq_ignore_ascii_case("https");
    let ua = to_wide("Veyntic/3.8.1");
    let w_host = to_wide(host);
    let w_method = to_wide("POST");
    let w_path = to_wide(path);
    let headers_str = format!("Content-Type: {}\r\n", content_type);
    let w_headers = to_wide(&headers_str);

    unsafe {
        let session = WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err("無法建立 WinHTTP 工作階段".to_string());
        }
        let _ = WinHttpSetTimeouts(session, 5000, 8000, 60000, 90000);
        if is_https {
            let tls_protos: u32 =
                WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
            let _ = WinHttpSetOption(
                Some(session),
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                Some(&tls_protos.to_ne_bytes()),
            );
        }

        let connect = WinHttpConnect(session, PCWSTR(w_host.as_ptr()), port, 0);
        if connect.is_null() {
            let _ = WinHttpCloseHandle(session);
            return Err(format!("無法連線至 {}:{}", host, port));
        }

        let flags = if is_https {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let req = WinHttpOpenRequest(
            connect,
            PCWSTR(w_method.as_ptr()),
            PCWSTR(w_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if req.is_null() {
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return Err("無法建立 LocalSend HTTP 請求".to_string());
        }

        if is_https {
            // 完整忽略 LocalSend 自簽憑證所有檢查（含 EKU WRONG_USAGE，避免 iOS/Android 自簽憑證被 Windows Schannel 拒絕）
            let sec_flags: u32 = SECURITY_FLAG_IGNORE_UNKNOWN_CA
                | SECURITY_FLAG_IGNORE_CERT_CN_INVALID
                | SECURITY_FLAG_IGNORE_CERT_DATE_INVALID
                | SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE;
            let _ = WinHttpSetOption(
                Some(req),
                WINHTTP_OPTION_SECURITY_FLAGS,
                Some(&sec_flags.to_ne_bytes()),
            );
        }

        if WinHttpSendRequest(
            req,
            Some(&w_headers[..w_headers.len() - 1]),
            None,
            0,
            total_len,
            0,
        )
        .is_err()
        {
            let err_code = GetLastError().0;
            let _ = WinHttpCloseHandle(req);
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return Err(format!("傳送請求至 {}:{} 失敗（WinHTTP {}）", host, port, err_code));
        }

        let mut remaining = file_len;
        let mut chunk_buf = [0u8; 65536];
        while remaining > 0 {
            let want = (remaining as usize).min(chunk_buf.len());
            let n = match file.read(&mut chunk_buf[..want]) {
                Ok(0) => {
                    let _ = WinHttpCloseHandle(req);
                    let _ = WinHttpCloseHandle(connect);
                    let _ = WinHttpCloseHandle(session);
                    return Err(format!(
                        "讀取檔案 {} 時提早結束（檔案可能已被更動）",
                        file_path.display()
                    ));
                }
                Ok(n) => n,
                Err(e) => {
                    let _ = WinHttpCloseHandle(req);
                    let _ = WinHttpCloseHandle(connect);
                    let _ = WinHttpCloseHandle(session);
                    return Err(format!("讀取傳送檔案 {} 失敗：{}", file_path.display(), e));
                }
            };
            let mut offset = 0usize;
            while offset < n {
                let mut written: u32 = 0;
                if WinHttpWriteData(
                    req,
                    Some(chunk_buf[offset..n].as_ptr() as *const _),
                    (n - offset) as u32,
                    &mut written,
                )
                .is_err()
                    || written == 0
                {
                    let _ = WinHttpCloseHandle(req);
                    let _ = WinHttpCloseHandle(connect);
                    let _ = WinHttpCloseHandle(session);
                    return Err(format!("串流寫入檔案至 {}:{} 失敗", host, port));
                }
                offset += written as usize;
            }
            remaining -= n as u64;
        }

        if WinHttpReceiveResponse(req, std::ptr::null_mut()).is_err() {
            let _ = WinHttpCloseHandle(req);
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return Err(format!("等待 {}:{} 回應失敗", host, port));
        }

        let mut status_code: u32 = 0;
        let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut _),
            &mut status_len,
            std::ptr::null_mut(),
        );

        let mut resp_bytes = Vec::new();
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(req, &mut avail).is_err() || avail == 0 {
                break;
            }
            let mut chunk = vec![0u8; avail.min(65536) as usize];
            let mut read: u32 = 0;
            if WinHttpReadData(req, chunk.as_mut_ptr() as *mut _, chunk.len() as u32, &mut read)
                .is_err()
                || read == 0
            {
                break;
            }
            if resp_bytes.len().saturating_add(read as usize) > MAX_HTTP_RESPONSE_BYTES {
                break;
            }
            resp_bytes.extend_from_slice(&chunk[..read as usize]);
        }

        let _ = WinHttpCloseHandle(req);
        let _ = WinHttpCloseHandle(connect);
        let _ = WinHttpCloseHandle(session);

        Ok((status_code as u16, String::from_utf8_lossy(&resp_bytes).to_string()))
    }
}

/// 透過 Windows 原生 WinHTTP 發送 HTTP 或 HTTPS 請求（自動允許區網 LocalSend 自簽憑證）
fn send_http_request(
    scheme: &str,
    host: &str,
    port: u16,
    method: &str,
    path: &str,
    content_type: &str,
    body: &[u8],
) -> Result<(u16, String), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::GetLastError;
    use windows::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
        WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
        SECURITY_FLAG_IGNORE_CERT_CN_INVALID, SECURITY_FLAG_IGNORE_CERT_DATE_INVALID,
        SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE, SECURITY_FLAG_IGNORE_UNKNOWN_CA,
        WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2,
        WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3, WINHTTP_OPEN_REQUEST_FLAGS,
        WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_OPTION_SECURITY_FLAGS, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_STATUS_CODE,
    };

    let is_https = scheme.eq_ignore_ascii_case("https");
    let ua = to_wide("Veyntic/3.8.1");
    let w_host = to_wide(host);
    let w_method = to_wide(method);
    let w_path = to_wide(path);
    let headers_str = format!("Content-Type: {}\r\n", content_type);
    let w_headers = to_wide(&headers_str);

    unsafe {
        let session = WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err("無法建立 WinHTTP 工作階段".to_string());
        }
        // 等待手機端點按「接受」最多給足 90 秒
        let _ = WinHttpSetTimeouts(session, 5000, 8000, 30000, 90000);
        if is_https {
            let tls_protos: u32 =
                WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
            let _ = WinHttpSetOption(
                Some(session),
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                Some(&tls_protos.to_ne_bytes()),
            );
        }

        let connect = WinHttpConnect(session, PCWSTR(w_host.as_ptr()), port, 0);
        if connect.is_null() {
            let _ = WinHttpCloseHandle(session);
            return Err(format!("無法連線至 {}:{}", host, port));
        }

        let flags = if is_https {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let req = WinHttpOpenRequest(
            connect,
            PCWSTR(w_method.as_ptr()),
            PCWSTR(w_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if req.is_null() {
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return Err("無法建立 LocalSend HTTP 請求".to_string());
        }

        if is_https {
            // 完整忽略 LocalSend 自簽憑證所有檢查（含 EKU WRONG_USAGE，避免 iOS/Android 自簽憑證被 Windows Schannel 拒絕）
            let sec_flags: u32 = SECURITY_FLAG_IGNORE_UNKNOWN_CA
                | SECURITY_FLAG_IGNORE_CERT_CN_INVALID
                | SECURITY_FLAG_IGNORE_CERT_DATE_INVALID
                | SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE;
            let _ = WinHttpSetOption(
                Some(req),
                WINHTTP_OPTION_SECURITY_FLAGS,
                Some(&sec_flags.to_ne_bytes()),
            );
        }

        let send_ok = WinHttpSendRequest(
            req,
            Some(&w_headers[..w_headers.len() - 1]),
            Some(body.as_ptr() as *const _),
            body.len() as u32,
            body.len() as u32,
            0,
        );
        if send_ok.is_err() || WinHttpReceiveResponse(req, std::ptr::null_mut()).is_err() {
            let err_code = GetLastError().0;
            let _ = WinHttpCloseHandle(req);
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return Err(format!("傳送請求至 {}:{} 失敗（WinHTTP {}）", host, port, err_code));
        }

        let mut status_code: u32 = 0;
        let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut _),
            &mut status_len,
            std::ptr::null_mut(),
        );

        let mut resp_bytes = Vec::new();
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(req, &mut avail).is_err() || avail == 0 {
                break;
            }
            let mut chunk = vec![0u8; avail.min(65536) as usize];
            let mut read: u32 = 0;
            if WinHttpReadData(req, chunk.as_mut_ptr() as *mut _, chunk.len() as u32, &mut read)
                .is_err()
                || read == 0
            {
                break;
            }
            if resp_bytes.len().saturating_add(read as usize) > MAX_HTTP_RESPONSE_BYTES {
                break;
            }
            resp_bytes.extend_from_slice(&chunk[..read as usize]);
        }

        let _ = WinHttpCloseHandle(req);
        let _ = WinHttpCloseHandle(connect);
        let _ = WinHttpCloseHandle(session);

        Ok((status_code as u16, String::from_utf8_lossy(&resp_bytes).to_string()))
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct LimitedVecWriter {
    buf: Vec<u8>,
    max_len: usize,
}

impl Write for LimitedVecWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.buf.len().saturating_add(data.len()) > self.max_len {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "HTTP Body 超過大小上限",
            ));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn read_body_bytes(
    stream: &mut TcpStream,
    leftover: &[u8],
    content_len: u64,
    is_chunked: bool,
    max_len: usize,
) -> std::io::Result<Vec<u8>> {
    if is_chunked {
        let mut writer = LimitedVecWriter {
            buf: Vec::new(),
            max_len,
        };
        decode_chunked_to_writer(stream, leftover, &mut writer)?;
        return Ok(writer.buf);
    }
    let target = content_len.min(max_len as u64) as usize;
    let mut out = Vec::with_capacity(target);
    out.extend_from_slice(&leftover[..leftover.len().min(target)]);
    let mut buf = [0u8; 8192];
    while out.len() < target {
        let want = (target - out.len()).min(buf.len());
        let n = stream.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

fn write_http_json(stream: &mut TcpStream, status: &str, json: &str) -> std::io::Result<()> {
    let resp = format!(
        "HTTP/1.1 {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        status,
        json.len(),
        json
    );
    stream.write_all(resp.as_bytes())
}

/// 標準 RFC 3986 `%XX` 解碼（不將 `+` 轉為空白，避免破壞 token 或編碼識別字）
fn percent_decode_strict(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn parse_simple_query(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in raw.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(percent_decode_strict(k), percent_decode_strict(v));
        }
    }
    map
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn random_token() -> String {
    let mut bytes = [0u8; 12];
    let ok = unsafe {
        use windows::Win32::Security::Cryptography::{
            BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        };
        BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG).is_ok()
    };
    if !ok {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(1);
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = ((nanos >> ((i % 8) * 8)) & 0xFF) as u8;
        }
    }
    let mut hex = String::with_capacity(24);
    for b in bytes {
        hex.push_str(&format!("{:02x}", b));
    }
    hex
}

fn guess_mime_type(file_name: &str) -> &'static str {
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
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "txt" | "md" | "log" => "text/plain",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_localsend_v2_peer_and_ignores_self() {
        let raw = r#"{"alias":"MyPhone","version":"2.0","deviceModel":"iPhone","deviceType":"mobile","fingerprint":"abc123","port":53317,"protocol":"https","announce":true}"#;
        let (peer, announce) = parse_peer_json(raw, "192.168.1.99", "local_fp").unwrap();
        assert_eq!(peer.alias, "MyPhone");
        assert_eq!(peer.port, 53317);
        assert_eq!(peer.protocol, "https");
        assert!(announce);

        // 自己的指紋必須略過
        assert!(parse_peer_json(raw, "192.168.1.99", "abc123").is_none());

        // 拒絕 port 0 或非私有區網位址
        let bad_port = r#"{"alias":"Bad","fingerprint":"fp2","port":0,"protocol":"http"}"#;
        assert!(parse_peer_json(bad_port, "192.168.1.99", "local_fp").is_none());
        assert!(parse_peer_json(raw, "8.8.8.8", "local_fp").is_none());
    }

    #[test]
    fn localsend_loopback_file_and_text_transfer_roundtrip() {
        let recv_dir = std::env::temp_dir().join(format!("veyntic_ls_recv_{}", std::process::id()));
        let _ = fs::create_dir_all(&recv_dir);
        let src_file = recv_dir.join("source_payload.txt");
        fs::write(&src_file, b"LocalSend v2 Rust Roundtrip!").unwrap();

        let receiver = LocalSendService::start(
            0,
            "ReceiverPC".to_string(),
            recv_dir.clone(),
            true,
            false,
        )
        .unwrap();

        let sender = LocalSendService::start(
            0,
            "SenderPC".to_string(),
            recv_dir.clone(),
            true,
            false,
        )
        .unwrap();

        let peer = LanPeer {
            fingerprint: receiver.fingerprint.clone(),
            alias: "ReceiverPC".to_string(),
            device_model: "Windows".to_string(),
            device_type: "desktop".to_string(),
            ip: "127.0.0.1".to_string(),
            port: receiver.port,
            protocol: "http".to_string(),
            last_seen: Some(Instant::now()),
        };

        // 1. 傳送文字（走 204 短文字特例）
        let txt_msg = sender.send_text_to_peer(&peer, "你好 LocalSend").unwrap();
        assert!(txt_msg.contains("ReceiverPC"));

        // 2. 傳送檔案
        let file_msg = sender.send_files_to_peer(&peer, &[src_file.clone()]).unwrap();
        assert!(file_msg.contains("1 個檔案"));

        let received = receiver.recent_received();
        assert!(received.len() >= 2);
        assert!(received.iter().any(|r| r.text_content.as_deref() == Some("你好 LocalSend")));
        assert!(received.iter().any(|r| r.kind == "file"));

        sender.stop();
        receiver.stop();
        let _ = fs::remove_dir_all(&recv_dir);
    }

    #[test]
    fn decodes_http_chunked_upload_body_completely() {
        let raw_chunked = b"5\r\nHello\r\n7\r\n, World\r\n1\r\n!\r\n0\r\n\r\n";
        let mut cursor = std::io::Cursor::new(&raw_chunked[4..]);
        let mut out = Vec::new();
        let n = decode_chunked_to_writer(&mut cursor, &raw_chunked[..4], &mut out).unwrap();
        assert_eq!(n, 13);
        assert_eq!(out, b"Hello, World!");
    }
}
