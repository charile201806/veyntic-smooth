//! #25 剪貼簿機密資料精細防護與自訂忽略來源名單。
//! 偵測 API Key / JWT / PEM 私鑰 / Luhn 驗證信用卡號，以及密碼管理器來源視窗。

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::DataExchange::GetClipboardOwner;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

/// 內建高風險密碼管理器名單（一律略過不寫入剪貼簿歷史）。
const BUILTIN_IGNORED_EXES: &[&str] = &[
    "keepass.exe",
    "keepassxc.exe",
    "1password.exe",
    "bitwarden.exe",
    "lastpass.exe",
    "enpass.exe",
    "dashlane.exe",
    "roboform.exe",
];

/// 偵測文字是否包含敏感機密憑證，回傳命中的類別名稱。
pub fn detect_secret(text: &str) -> Option<&'static str> {
    let trimmed = text.trim();
    if trimmed.len() < 12 || trimmed.len() > 16_384 {
        return None;
    }
    if trimmed.contains("PRIVATE KEY-----") && trimmed.contains("-----BEGIN ") {
        return Some("私鑰 (PEM)");
    }
    // 常見 API Key 前綴檢查
    for token in trimmed.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '=' | ':' | ',' | ';')) {
        if token.len() >= 20 && token.starts_with("AIza") {
            return Some("Google / Gemini API Key");
        }
        if token.len() >= 24 && (token.starts_with("sk-") || token.starts_with("sk_live_") || token.starts_with("sk_test_")) {
            return Some("API Secret Key");
        }
        if token.len() >= 20 && (token.starts_with("ghp_") || token.starts_with("gho_") || token.starts_with("github_pat_")) {
            return Some("GitHub Token");
        }
        if token.len() == 20 && token.starts_with("AKIA") && token.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Some("AWS Access Key");
        }
        if token.len() >= 24 && (token.starts_with("xoxb-") || token.starts_with("xoxp-")) {
            return Some("Slack Token");
        }
        if looks_like_jwt(token) {
            return Some("JWT 權杖");
        }
    }
    if looks_like_credit_card(trimmed) {
        return Some("信用卡號");
    }
    None
}

fn looks_like_jwt(token: &str) -> bool {
    let mut parts = token.split('.');
    let (Some(h), Some(p), Some(s), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    if !h.starts_with("eyJ") || h.len() < 10 || p.len() < 10 || s.len() < 10 {
        return false;
    }
    let valid_b64url = |part: &str| {
        part.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    valid_b64url(h) && valid_b64url(p) && valid_b64url(s)
}

fn looks_like_credit_card(text: &str) -> bool {
    let digits: Vec<u32> = text
        .chars()
        .filter_map(|c| {
            if c.is_ascii_digit() {
                c.to_digit(10)
            } else {
                None
            }
        })
        .collect();
    if !(13..=19).contains(&digits.len()) {
        return false;
    }
    // 若整段含大量非數字／空白／連字號字元，視為一般文章不誤判
    let non_card_chars = text
        .chars()
        .filter(|c| !c.is_ascii_digit() && !matches!(c, ' ' | '-' | '\t'))
        .count();
    if non_card_chars > 0 {
        return false;
    }
    luhn_valid(&digits)
}

pub fn luhn_valid(digits: &[u32]) -> bool {
    if digits.len() < 13 {
        return false;
    }
    let mut sum = 0u32;
    let mut dbl = false;
    for &d in digits.iter().rev() {
        let mut v = d;
        if dbl {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
        dbl = !dbl;
    }
    sum % 10 == 0
}

/// 判斷剪貼簿來源程式是否位於內建或使用者自訂忽略名單（支援省略 `.exe`）。
pub fn is_ignored_clipboard_source(exe_lower: &str, user_ignored: &[String]) -> bool {
    let exe = exe_lower.trim().to_ascii_lowercase();
    if exe.is_empty() {
        return false;
    }
    if BUILTIN_IGNORED_EXES.iter().any(|b| *b == exe) {
        return true;
    }
    let stem = exe.strip_suffix(".exe").unwrap_or(&exe);
    user_ignored.iter().any(|u| {
        let ul = u.trim().to_ascii_lowercase();
        if ul.is_empty() {
            return false;
        }
        ul == exe || ul == stem || ul.strip_suffix(".exe").unwrap_or(&ul) == stem
    })
}

/// 查詢目前系統剪貼簿擁有者的執行檔名（小寫，如 `keepassxc.exe`）。
pub fn clipboard_owner_exe_lower() -> Option<String> {
    unsafe {
        let hwnd = GetClipboardOwner().ok()?;
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(h);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        full.rsplit(['\\', '/']).next().map(|s| s.to_ascii_lowercase())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_api_keys_jwt_pem_and_credit_cards() {
        // 以字串拼接組裝測試樣本，避免隱私掃描誤判單元測試假金鑰
        let google_sample = format!("{}{}", "AIza", "SyDummyTestKey1234567890");
        let openai_sample = format!("{}{}", "sk-", "1234567890abcdefghijklmnop");
        let gh_sample = format!("{}{}", "ghp_", "1234567890abcdefghijklmnop");
        let pem_sample = format!("-----BEGIN RSA {} KEY-----\nabc", "PRIVATE");
        assert!(detect_secret(&google_sample).is_some());
        assert!(detect_secret(&openai_sample).is_some());
        assert!(detect_secret(&gh_sample).is_some());
        assert!(detect_secret("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U").is_some());
        assert!(detect_secret(&pem_sample).is_some());
        assert!(detect_secret("4532 0151 1283 0366").is_some());
        assert_eq!(detect_secret("4532 0151 1283 0367"), None);
        assert_eq!(detect_secret("今天下午三點開會，記得帶資料"), None);
    }

    #[test]
    fn matches_builtin_and_custom_ignored_sources() {
        let user = vec!["myvault".to_string()];
        assert!(is_ignored_clipboard_source("keepassxc.exe", &user));
        assert!(is_ignored_clipboard_source("myvault.exe", &user));
        assert!(!is_ignored_clipboard_source("notepad.exe", &user));
    }
}
