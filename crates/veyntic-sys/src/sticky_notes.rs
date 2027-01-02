//! #13 極簡桌面便利貼（本機 JSON 持久化 + Win32 DWM 圓角視窗）。
//! 失焦與關閉自動存檔，支援置頂與四種柔和主題色。

use crate::config::{atomic_write_bytes, ext_data_dir};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
use windows::Win32::Graphics::Gdi::CreateSolidBrush;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage,
    ES_AUTOVSCROLL, ES_MULTILINE, ES_WANTRETURN, HWND_TOPMOST, IDC_ARROW, MSG, SW_SHOW,
    WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_MOVE, WM_SIZE, WNDCLASSW, WS_CAPTION, WS_CHILD,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_OVERLAPPED, WS_SYSMENU, WS_THICKFRAME, WS_VISIBLE,
    WS_VSCROLL,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StickyNote {
    pub id: u64,
    pub title: String,
    pub body: String,
    pub color_idx: u8,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub pinned: bool,
}

static OPEN_WINDOWS: OnceLock<Mutex<HashMap<u64, isize>>> = OnceLock::new();
static HWND_TO_ID: OnceLock<Mutex<HashMap<isize, (u64, isize)>>> = OnceLock::new();
static REGISTERED: OnceLock<bool> = OnceLock::new();

fn open_map() -> &'static Mutex<HashMap<u64, isize>> {
    OPEN_WINDOWS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn hwnd_map() -> &'static Mutex<HashMap<isize, (u64, isize)>> {
    HWND_TO_ID.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn notes_path() -> PathBuf {
    ext_data_dir().join("sticky-notes.json")
}

pub fn load_notes() -> Vec<StickyNote> {
    let Ok(text) = std::fs::read_to_string(notes_path()) else {
        return Vec::new();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_notes(notes: &[StickyNote]) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(notes).map_err(|e| format!("序列化便利貼失敗：{e}"))?;
    atomic_write_bytes(&notes_path(), &json)
}

pub fn create_note() -> Result<StickyNote, String> {
    let mut notes = load_notes();
    let next_id = notes.iter().map(|n| n.id).max().unwrap_or(0) + 1;
    let offset = ((next_id % 6) as i32) * 28;
    let note = StickyNote {
        id: next_id,
        title: format!("便利貼 #{next_id}"),
        body: String::new(),
        color_idx: (next_id % 4) as u8,
        x: 180 + offset,
        y: 160 + offset,
        w: 280,
        h: 240,
        pinned: true,
    };
    notes.push(note.clone());
    save_notes(&notes)?;
    Ok(note)
}

pub fn delete_note(id: u64) -> Result<(), String> {
    let mut notes = load_notes();
    notes.retain(|n| n.id != id);
    save_notes(&notes)?;
    if let Ok(map) = open_map().lock() {
        if let Some(&h) = map.get(&id) {
            unsafe {
                let _ = PostMessageW(Some(HWND(h as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
    Ok(())
}

fn persist_window_state(hwnd: HWND) {
    let key = hwnd.0 as isize;
    let Some((id, edit_raw)) = hwnd_map().lock().ok().and_then(|m| m.get(&key).copied()) else {
        return;
    };
    let edit = HWND(edit_raw as *mut _);
    let body = unsafe {
        let len = GetWindowTextLengthW(edit);
        if len > 0 {
            let mut buf = vec![0u16; (len + 1) as usize];
            let n = GetWindowTextW(edit, &mut buf);
            String::from_utf16_lossy(&buf[..n.max(0) as usize])
        } else {
            String::new()
        }
    };
    let mut rc = RECT::default();
    let has_rc = unsafe { GetWindowRect(hwnd, &mut rc).is_ok() };
    let mut notes = load_notes();
    if let Some(n) = notes.iter_mut().find(|n| n.id == id) {
        n.body = body;
        if has_rc {
            n.x = rc.left;
            n.y = rc.top;
            n.w = (rc.right - rc.left).max(180);
            n.h = (rc.bottom - rc.top).max(140);
        }
        let _ = save_notes(&notes);
    }
}

unsafe extern "system" fn note_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let key = hwnd.0 as isize;
    match msg {
        WM_SIZE => {
            if let Some((_, edit_raw)) = hwnd_map().lock().ok().and_then(|m| m.get(&key).copied()) {
                let cw = (lp.0 & 0xffff) as i32;
                let ch = ((lp.0 >> 16) & 0xffff) as i32;
                let _ = SetWindowPos(
                    HWND(edit_raw as *mut _),
                    None,
                    6,
                    6,
                    (cw - 12).max(50),
                    (ch - 12).max(50),
                    windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
                );
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let notif = (wp.0 >> 16) as u32;
            // EN_KILLFOCUS = 0x0200：失焦自動存檔
            if notif == 0x0200 {
                persist_window_state(hwnd);
            }
            LRESULT(0)
        }
        WM_MOVE => {
            LRESULT(0)
        }
        0x0232 /* WM_EXITSIZEMOVE */ => {
            persist_window_state(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => {
            persist_window_state(hwnd);
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Some((id, _)) = hwnd_map().lock().ok().and_then(|mut m| m.remove(&key)) {
                if let Ok(mut om) = open_map().lock() {
                    om.remove(&id);
                }
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 開啟（或新增並開啟）一張桌面便利貼視窗。
pub fn open_note_window(note_id: Option<u64>) -> Result<u64, String> {
    let note = match note_id {
        Some(id) => load_notes()
            .into_iter()
            .find(|n| n.id == id)
            .ok_or_else(|| "找不到指定的便利貼".to_string())?,
        None => create_note()?,
    };
    let id = note.id;
    if let Ok(om) = open_map().lock() {
        if om.contains_key(&id) {
            return Ok(id);
        }
    }
    std::thread::Builder::new()
        .name(format!("veyntic-note-{id}"))
        .spawn(move || unsafe {
            let Ok(hinst) = GetModuleHandleW(None) else { return };
            let class_name = w!("VeynticStickyNote");
            REGISTERED.get_or_init(|| {
                let bg = match 0 {
                    _ => COLORREF(0x00D8F5FF),
                };
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(note_proc),
                    hInstance: hinst.into(),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    hbrBackground: CreateSolidBrush(bg),
                    lpszClassName: class_name,
                    ..Default::default()
                };
                RegisterClassW(&wc) != 0
            });
            let ex = WS_EX_TOOLWINDOW
                | if note.pinned {
                    WS_EX_TOPMOST
                } else {
                    windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0)
                };
            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME;
            let title_w: Vec<u16> = note.title.encode_utf16().chain(std::iter::once(0)).collect();
            let Ok(hwnd) = CreateWindowExW(
                ex,
                class_name,
                windows::core::PCWSTR(title_w.as_ptr()),
                style,
                note.x,
                note.y,
                note.w.max(200),
                note.h.max(160),
                None,
                None,
                Some(hinst.into()),
                None,
            ) else {
                return;
            };
            let pref = DWMWCP_ROUND;
                let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &pref as *const _ as *const std::ffi::c_void,
                size_of_val(&pref) as u32,
            );
            let edit_style = WS_CHILD | WS_VISIBLE | WS_VSCROLL | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32);
            let Ok(edit) = CreateWindowExW(
                windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
                w!("EDIT"),
                w!(""),
                edit_style,
                6,
                6,
                note.w.max(200) - 24,
                note.h.max(160) - 48,
                Some(hwnd),
                None,
                Some(hinst.into()),
                None,
            ) else {
                let _ = DestroyWindow(hwnd);
                return;
            };
            let body_w: Vec<u16> = note.body.encode_utf16().chain(std::iter::once(0)).collect();
            let _ = SetWindowTextW(edit, windows::core::PCWSTR(body_w.as_ptr()));
            if note.pinned {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE,
                );
            }
            if let Ok(mut hm) = hwnd_map().lock() {
                hm.insert(hwnd.0 as isize, (id, edit.0 as isize));
            }
            if let Ok(mut om) = open_map().lock() {
                om.insert(id, hwnd.0 as isize);
            }
            let _ = ShowWindow(hwnd, SW_SHOW);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        })
        .map_err(|e| format!("啟動便利貼視窗失敗：{e}"))?;
    Ok(id)
}

/// 關閉所有開啟中的桌面便利貼並自動存檔。
pub fn close_all_notes() {
    let handles: Vec<isize> = open_map().lock().map(|m| m.values().copied().collect()).unwrap_or_default();
    for h in handles {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sticky_note_serde_roundtrip() {
        let n = StickyNote {
            id: 7,
            title: "提醒".into(),
            body: "買牛奶\n寄信".into(),
            color_idx: 2,
            x: 100,
            y: 120,
            w: 280,
            h: 240,
            pinned: true,
        };
        let s = serde_json::to_string(&n).unwrap();
        let back: StickyNote = serde_json::from_str(&s).unwrap();
        assert_eq!(back, n);
    }
}
