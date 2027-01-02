//! #19 檔案總管右鍵「以 Veyntic 跨裝置快傳」選單註冊（僅寫入 HKCU，免系統管理員權限）。

use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
};

const MENU_SUBKEY: &str = r"Software\Classes\*\shell\VeynticSend";
const CMD_SUBKEY: &str = r"Software\Classes\*\shell\VeynticSend\command";

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 寫入或移除目前使用者的檔案總管右鍵快傳選單。
pub fn set_explorer_context_menu(enabled: bool, exe_path: &Path) -> Result<(), String> {
    unsafe {
        if !enabled {
            let key_w = to_wide(MENU_SUBKEY);
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(key_w.as_ptr()));
            return Ok(());
        }
        let exe_str = exe_path.to_string_lossy();
        let label = "以 Veyntic 跨裝置快傳";
        let command = format!("\"{exe_str}\" --send \"%1\"");

        let mut h_menu = HKEY::default();
        let menu_w = to_wide(MENU_SUBKEY);
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(menu_w.as_ptr()),
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut h_menu,
            None,
        );
        if rc.is_err() {
            return Err("無法建立右鍵選單登錄機碼".into());
        }
        let label_w = to_wide(label);
        let _ = RegSetValueExW(
            h_menu,
            PCWSTR::null(),
            None,
            REG_SZ,
            Some(std::slice::from_raw_parts(
                label_w.as_ptr() as *const u8,
                label_w.len() * 2,
            )),
        );
        let icon_w = to_wide(&format!("\"{exe_str}\",0"));
        let icon_name = to_wide("Icon");
        let _ = RegSetValueExW(
            h_menu,
            PCWSTR(icon_name.as_ptr()),
            None,
            REG_SZ,
            Some(std::slice::from_raw_parts(
                icon_w.as_ptr() as *const u8,
                icon_w.len() * 2,
            )),
        );
        let _ = RegCloseKey(h_menu);

        let mut h_cmd = HKEY::default();
        let cmd_w = to_wide(CMD_SUBKEY);
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(cmd_w.as_ptr()),
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut h_cmd,
            None,
        );
        if rc.is_err() {
            return Err("無法建立右鍵選單 command 機碼".into());
        }
        let cmd_val_w = to_wide(&command);
        let _ = RegSetValueExW(
            h_cmd,
            PCWSTR::null(),
            None,
            REG_SZ,
            Some(std::slice::from_raw_parts(
                cmd_val_w.as_ptr() as *const u8,
                cmd_val_w.len() * 2,
            )),
        );
        let _ = RegCloseKey(h_cmd);
    }
    Ok(())
}
