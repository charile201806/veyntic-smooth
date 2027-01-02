//! WinHTTP 輕量下載工具（支援 HTTPS / HTTP 請求、系統代理與本機檔案路徑讀取）

use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Write;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use windows::core::{w, HSTRING};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts, WinHttpWriteData, URL_COMPONENTS,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_INTERNET_SCHEME_HTTP,
    WINHTTP_INTERNET_SCHEME_HTTPS, WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP, WINHTTP_QUERY_CONTENT_LENGTH,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

struct WinHttpHandle(*mut c_void);

impl WinHttpHandle {
    fn new(ptr: *mut c_void) -> Result<Self, String> {
        if ptr.is_null() {
            Err("WinHTTP 建立控制代碼失敗".to_string())
        } else {
            Ok(Self(ptr))
        }
    }
}

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

/// 判斷來源字串是否為本機或區網檔案路徑（非 `http://` / `https://`）
pub fn resolve_local_path(source: &str) -> Option<PathBuf> {
    let trimmed = source.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return None;
    }
    if let Some(rest) = trimmed
        .strip_prefix("file:///")
        .or_else(|| trimmed.strip_prefix("FILE:///"))
    {
        return Some(PathBuf::from(rest.replace('/', "\\")));
    }
    let p = PathBuf::from(trimmed);
    p.is_absolute().then_some(p)
}

/// 讀取遠端或本機 UTF-8 文字檔（供抓取 `update.json` 使用）
pub fn fetch_text(source: &str, max_bytes: usize) -> Result<String, String> {
    if let Some(local) = resolve_local_path(source) {
        let bytes = fs::read(&local).map_err(|e| format!("讀取本機更新清單失敗：{e}"))?;
        if bytes.len() > max_bytes {
            return Err("更新清單檔案過大".to_string());
        }
        return Ok(String::from_utf8_lossy(&bytes).into_owned());
    }
    let mut out = Vec::new();
    winhttp_download(source, max_bytes as u64, |chunk, _, _| {
        out.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// 下載更新包至指定檔案路徑（支援遠端 HTTP/HTTPS 與本機檔案複製），並即時回報 `(received, total)`。
pub fn download_to_file(
    source: &str,
    dest: &Path,
    max_bytes: u64,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("建立暫存資料夾失敗：{e}"))?;
        }
    }
    if let Some(local) = resolve_local_path(source) {
        let meta = fs::metadata(&local).map_err(|e| format!("找不到本機更新檔：{e}"))?;
        if meta.len() > max_bytes {
            return Err("更新檔大小超過安全上限".to_string());
        }
        fs::copy(&local, dest).map_err(|e| format!("複製本機更新檔失敗：{e}"))?;
        on_progress(meta.len(), meta.len());
        return Ok(());
    }

    let mut file = File::create(dest).map_err(|e| format!("建立下載暫存檔失敗：{e}"))?;
    let res = winhttp_download(source, max_bytes, |chunk, received, total| {
        file.write_all(chunk)
            .map_err(|e| format!("寫入下載暫存檔失敗：{e}"))?;
        on_progress(received, total);
        Ok(())
    });
    if res.is_err() {
        let _ = fs::remove_file(dest);
    } else {
        file.sync_all()
            .map_err(|e| format!("同步下載暫存檔失敗：{e}"))?;
    }
    res
}

fn winhttp_download(
    url: &str,
    max_bytes: u64,
    mut on_chunk: impl FnMut(&[u8], u64, u64) -> Result<(), String>,
) -> Result<(), String> {
    unsafe {
        let wide: Vec<u16> = url.trim().encode_utf16().collect();
        if wide.is_empty() {
            return Err("更新網址不可為空".to_string());
        }
        let mut comp = URL_COMPONENTS {
            dwStructSize: size_of::<URL_COMPONENTS>() as u32,
            dwHostNameLength: u32::MAX,
            dwUrlPathLength: u32::MAX,
            ..Default::default()
        };
        WinHttpCrackUrl(&wide, 0, &mut comp).map_err(|_| "更新網址格式無效".to_string())?;
        let is_https = if comp.nScheme == WINHTTP_INTERNET_SCHEME_HTTPS {
            true
        } else if comp.nScheme == WINHTTP_INTERNET_SCHEME_HTTP {
            false
        } else {
            return Err("僅支援 HTTP 或 HTTPS 更新來源".to_string());
        };

        let host = HSTRING::from_wide(std::slice::from_raw_parts(
            comp.lpszHostName.0,
            comp.dwHostNameLength as usize,
        ));
        let after = comp.lpszHostName.0.offset_from(wide.as_ptr()) as usize
            + comp.dwHostNameLength as usize;
        let path_wide = build_request_path(&wide[after..]);
        let path = HSTRING::from_wide(&path_wide);

        let agent = HSTRING::from(concat!("VeynticSmooth/", env!("CARGO_PKG_VERSION")));
        let session = WinHttpHandle::new(WinHttpOpen(
            &agent,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            None,
            None,
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 60_000)
            .map_err(|_| "設定 WinHTTP 逾時失敗".to_string())?;

        let connect = WinHttpHandle::new(WinHttpConnect(session.0, &host, comp.nPort, 0))?;
        let flags = if is_https {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let req = WinHttpHandle::new(WinHttpOpenRequest(
            connect.0,
            w!("GET"),
            &path,
            None,
            None,
            std::ptr::null(),
            flags,
        ))?;

        // 明確允許 HTTPS 302 重新導向（例如 GitHub Releases → objects.githubusercontent.com），並禁止降級至 HTTP
        let redirect_policy = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP.to_ne_bytes();
        let _ = WinHttpSetOption(
            Some(req.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&redirect_policy),
        );

        WinHttpSendRequest(req.0, None, None, 0, 0, 0)
            .map_err(|e| format!("連線更新伺服器失敗（0x{:08X}）", e.code().0 as u32))?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut())
            .map_err(|e| format!("接收更新伺服器回應失敗（0x{:08X}）", e.code().0 as u32))?;

        let (mut status, mut status_len) = (0u32, 4u32);
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            None,
            Some((&mut status as *mut u32).cast::<c_void>()),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|_| "無法讀取 HTTP 狀態碼".to_string())?;
        if status != 200 {
            return Err(format!("更新伺服器回應 HTTP {status}"));
        }

        let (mut content_len, mut cl_size) = (0u32, 4u32);
        let total = if WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            None,
            Some((&mut content_len as *mut u32).cast::<c_void>()),
            &mut cl_size,
            std::ptr::null_mut(),
        )
        .is_ok()
        {
            content_len as u64
        } else {
            0
        };

        let mut received = 0u64;
        let mut buf = [0u8; 32 * 1024];
        loop {
            let mut read = 0u32;
            WinHttpReadData(
                req.0,
                buf.as_mut_ptr().cast::<c_void>(),
                buf.len() as u32,
                &mut read,
            )
            .map_err(|e| format!("讀取更新串流失敗（0x{:08X}）", e.code().0 as u32))?;
            if read == 0 {
                break;
            }
            received = received.saturating_add(read as u64);
            if received > max_bytes {
                return Err("更新檔大小超過安全上限".to_string());
            }
            on_chunk(&buf[..read as usize], received, total)?;
        }
        Ok(())
    }
}

/// 以 HTTPS POST 傳送 JSON 請求並回傳 UTF-8 回應本文（嚴禁在錯誤訊息中洩漏標頭或金鑰）。
pub fn post_json(
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    max_bytes: usize,
) -> Result<String, String> {
    unsafe {
        let wide: Vec<u16> = url.trim().encode_utf16().collect();
        if wide.is_empty() {
            return Err("請求網址不可為空".to_string());
        }
        let mut comp = URL_COMPONENTS {
            dwStructSize: size_of::<URL_COMPONENTS>() as u32,
            dwHostNameLength: u32::MAX,
            dwUrlPathLength: u32::MAX,
            ..Default::default()
        };
        WinHttpCrackUrl(&wide, 0, &mut comp).map_err(|_| "請求網址格式無效".to_string())?;
        if comp.nScheme != WINHTTP_INTERNET_SCHEME_HTTPS {
            return Err("POST API 請求僅允許 HTTPS 安全連線".to_string());
        }
        let host = HSTRING::from_wide(std::slice::from_raw_parts(
            comp.lpszHostName.0,
            comp.dwHostNameLength as usize,
        ));
        let after = comp.lpszHostName.0.offset_from(wide.as_ptr()) as usize
            + comp.dwHostNameLength as usize;
        let path_wide = build_request_path(&wide[after..]);
        let path = HSTRING::from_wide(&path_wide);

        let agent = HSTRING::from(concat!("VeynticSmooth/", env!("CARGO_PKG_VERSION")));
        let session = WinHttpHandle::new(WinHttpOpen(
            &agent,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            None,
            None,
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 20_000, 35_000)
            .map_err(|_| "設定 WinHTTP 逾時失敗".to_string())?;
        let connect = WinHttpHandle::new(WinHttpConnect(session.0, &host, comp.nPort, 0))?;
        let req = WinHttpHandle::new(WinHttpOpenRequest(
            connect.0,
            w!("POST"),
            &path,
            None,
            None,
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        let mut hdr_text = String::from("Content-Type: application/json\r\n");
        for (k, v) in headers {
            if !k.contains(['\r', '\n']) && !v.contains(['\r', '\n']) {
                hdr_text.push_str(&format!("{k}: {v}\r\n"));
            }
        }
        let hdr_wide: Vec<u16> = hdr_text.encode_utf16().collect();
        WinHttpSendRequest(req.0, Some(&hdr_wide), None, 0, body.len() as u32, 0)
            .map_err(|e| format!("發送 HTTPS 請求失敗（0x{:08X}）", e.code().0 as u32))?;
        if !body.is_empty() {
            let mut written = 0u32;
            WinHttpWriteData(req.0, Some(body.as_ptr().cast::<c_void>()), body.len() as u32, &mut written)
                .map_err(|e| format!("寫入請求本文失敗（0x{:08X}）", e.code().0 as u32))?;
        }
        WinHttpReceiveResponse(req.0, std::ptr::null_mut())
            .map_err(|e| format!("接收伺服器回應失敗（0x{:08X}）", e.code().0 as u32))?;

        let (mut status, mut status_len) = (0u32, 4u32);
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            None,
            Some((&mut status as *mut u32).cast::<c_void>()),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|_| "無法讀取 HTTP 狀態碼".to_string())?;

        let mut out = Vec::new();
        let mut buf = [0u8; 16 * 1024];
        loop {
            let mut read = 0u32;
            WinHttpReadData(req.0, buf.as_mut_ptr().cast::<c_void>(), buf.len() as u32, &mut read)
                .map_err(|e| format!("讀取回應串流失敗（0x{:08X}）", e.code().0 as u32))?;
            if read == 0 {
                break;
            }
            if out.len().saturating_add(read as usize) > max_bytes {
                return Err("API 回應超過大小上限".to_string());
            }
            out.extend_from_slice(&buf[..read as usize]);
        }
        if !(200..300).contains(&status) {
            return Err(format!("API 回應 HTTP {status}"));
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
}

fn build_request_path(rest: &[u16]) -> Vec<u16> {
    let rest = if rest.first() == Some(&(b':' as u16)) {
        let digits = rest[1..]
            .iter()
            .take_while(|c| (b'0' as u16..=b'9' as u16).contains(c))
            .count();
        &rest[1 + digits..]
    } else {
        rest
    };
    let end = rest
        .iter()
        .position(|c| *c == b'#' as u16)
        .unwrap_or(rest.len());
    let rest = &rest[..end];
    let mut out = Vec::with_capacity(rest.len() + 1);
    if rest.first() != Some(&(b'/' as u16)) {
        out.push(b'/' as u16);
    }
    out.extend_from_slice(rest);
    out
}
