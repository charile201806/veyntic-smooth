//! Everything written outside the data folder: starting with Windows, the installed copy, and
//! the connection to Claude Code. All of it belongs to the current user and can be undone.
use crate::win::{call, Call};
use smooth_core::i18n::tr;
use smooth_core::store::write_atomic;
use smooth_core::APP;
use smooth_platform::{apps, taskbar, util};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use windows::core::{Error, HSTRING};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Registry::HKEY_CURRENT_USER;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::WindowsAndMessaging::*;

type Done = windows::core::Result<()>;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Task Manager's switch for it.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const REMOVE: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Veyntic";
const LEGACY_REMOVE: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Smooth";

fn exe() -> PathBuf {
    std::env::current_exe().unwrap_or_default()
}
fn wrong(m: impl std::fmt::Display) -> Error {
    Error::new(E_FAIL, m.to_string())
}

const LEGACY_APP: &str = "Smooth";

fn startup_disabled(name: &str) -> bool {
    util::reg_bytes(HKEY_CURRENT_USER, APPROVED, name).is_some_and(|b| b.first().is_some_and(|b| b & 1 != 0))
}

fn unquote_reg_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.split_once('"').map(|(p, _)| p)) {
        return PathBuf::from(inner);
    }
    // 處理未加雙引號但路徑含空白（例如 C:\Program Files\Veyntic\Veyntic.exe --arg），以 .exe 邊界擷取完整路徑
    let lower = trimmed.to_ascii_lowercase();
    if let Some(pos) = lower.find(".exe") {
        let end = pos + 4;
        if end == trimmed.len() || trimmed.as_bytes()[end].is_ascii_whitespace() {
            return PathBuf::from(&trimmed[..end]);
        }
    }
    PathBuf::from(trimmed.split_whitespace().next().unwrap_or(trimmed))
}

/// 啟動時自動遷移舊版 `Smooth` 開機自啟動登錄檔鍵值至 `Veyntic`，
/// 並在現有 `Veyntic` 自啟動路徑失效或更名時自動修正為目前執行檔路徑。
pub fn migrate_autostart() {
    let cur = exe();
    if !cur.is_file() {
        return;
    }
    let cur_cmd = format!("\"{}\"", cur.display());
    let has_current = util::reg_text(HKEY_CURRENT_USER, RUN, APP);
    let has_legacy = util::reg_text(HKEY_CURRENT_USER, RUN, LEGACY_APP);

    match has_current {
        Some(existing) => {
            if !startup_disabled(APP) {
                let recorded = unquote_reg_path(&existing);
                // 若原本指向已搬移／不存在的舊路徑，或同資料夾從 smooth.exe 升級為 Veyntic.exe，自動修正
                let same_dir = match (recorded.parent(), cur.parent()) {
                    (Some(a), Some(b)) => same_path(a, b),
                    _ => false,
                };
                if !recorded.is_file() || (same_dir && !same_path(&recorded, &cur)) {
                    let _ = util::reg_set_text(HKEY_CURRENT_USER, RUN, APP, &cur_cmd);
                }
            }
            // 無論工作管理員是否停用 Veyntic，只要已存在 Veyntic 鍵值就應清理殘留的舊版 Smooth 啟動項
            if has_legacy.is_some() {
                util::reg_delete(HKEY_CURRENT_USER, RUN, LEGACY_APP);
                util::reg_delete(HKEY_CURRENT_USER, APPROVED, LEGACY_APP);
            }
        }
        None => {
            if has_legacy.is_some() && !startup_disabled(LEGACY_APP) {
                util::reg_delete(HKEY_CURRENT_USER, APPROVED, APP);
                if util::reg_set_text(HKEY_CURRENT_USER, RUN, APP, &cur_cmd).is_ok() {
                    util::reg_delete(HKEY_CURRENT_USER, RUN, LEGACY_APP);
                    util::reg_delete(HKEY_CURRENT_USER, APPROVED, LEGACY_APP);
                }
            }
        }
    }
}

/// Windows 大小寫無關路徑比對輔助函式。
fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

pub fn autostart() -> bool {
    !startup_disabled(APP) && util::reg_text(HKEY_CURRENT_USER, RUN, APP).is_some()
}
pub fn set_autostart(on: bool) -> Done {
    util::reg_delete(HKEY_CURRENT_USER, APPROVED, APP);
    util::reg_delete(HKEY_CURRENT_USER, RUN, LEGACY_APP);
    util::reg_delete(HKEY_CURRENT_USER, APPROVED, LEGACY_APP);
    if on {
        util::reg_set_text(HKEY_CURRENT_USER, RUN, APP, &format!("\"{}\"", exe().display()))
    } else {
        util::reg_delete(HKEY_CURRENT_USER, RUN, APP);
        Ok(())
    }
}

fn folder(var: &str, rest: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(var).unwrap_or_default()).join(rest)
}
fn home() -> PathBuf {
    folder("LOCALAPPDATA", r"Programs\Veyntic")
}
fn legacy_home() -> PathBuf {
    folder("LOCALAPPDATA", r"Programs\Smooth")
}
fn shortcut() -> PathBuf {
    folder("APPDATA", r"Microsoft\Windows\Start Menu\Programs\Veyntic.lnk")
}
fn legacy_shortcut() -> PathBuf {
    folder("APPDATA", r"Microsoft\Windows\Start Menu\Programs\Smooth.lnk")
}

/// Ask the running copy to leave, and wait until its file is free.
fn stop(file: &Path) -> Done {
    call(Call::Quit);
    for _ in 0..60 {
        if !file.exists() || std::fs::OpenOptions::new().write(true).open(file).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(wrong(tr("Smooth is still running")))
}

/// Whether this is the installed copy, and not one that runs from where it was downloaded to.
pub fn installed() -> bool {
    let cur = exe();
    same_path(&cur, &home().join("Veyntic.exe")) || same_path(&cur, &legacy_home().join("smooth.exe"))
}
/// Install from inside the running program. A second process does it, as this one has to leave for the installed copy.
pub fn begin() -> Done {
    Command::new(exe()).arg("--install").spawn().map(drop).map_err(wrong)
}
/// Copy this program to the user's programs, with a shortcut and an entry in Installed apps.
pub fn install() -> Done {
    // Shortcuts are written by a COM object.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    let (from, to) = (exe(), home().join("Veyntic.exe"));
    let different = !same_path(&from, &to);
    if different {
        stop(&to)?;
        std::fs::create_dir_all(home()).map_err(wrong)?;
        std::fs::copy(&from, &to).map_err(wrong)?;
        // 同步複製更新守護程式（若同目錄存在）
        if let Some(src_dir) = from.parent() {
            let guard = src_dir.join("veyntic-guard.exe");
            if guard.is_file() {
                let _ = std::fs::copy(&guard, home().join("veyntic-guard.exe"));
            }
        }
    }
    let path = to.to_string_lossy();
    apps::write_link(&shortcut(), &path, "", tr("A shell for Windows 11"))?;
    let _ = std::fs::remove_file(legacy_shortcut());
    util::reg_delete_tree(HKEY_CURRENT_USER, LEGACY_REMOVE);
    let size = to.metadata().map(|m| m.len() / 1024).unwrap_or(0) as u32;
    for (k, v) in [
        ("DisplayName", APP),
        ("DisplayVersion", env!("CARGO_PKG_VERSION")),
        ("Publisher", env!("CARGO_PKG_AUTHORS")),
        ("DisplayIcon", &path),
        ("InstallLocation", &home().to_string_lossy()),
        ("UninstallString", &format!("\"{path}\" --uninstall")),
    ] {
        util::reg_set_text(HKEY_CURRENT_USER, REMOVE, k, v)?;
    }
    for (k, v) in [("EstimatedSize", size), ("NoModify", 1), ("NoRepair", 1)] {
        util::reg_set_u32(HKEY_CURRENT_USER, REMOVE, k, v)?;
    }
    if different {
        // From now on Windows starts the installed copy, not the downloaded one.
        if util::reg_text(HKEY_CURRENT_USER, RUN, APP).is_some() {
            util::reg_set_text(HKEY_CURRENT_USER, RUN, APP, &format!("\"{path}\""))?;
        }
        Command::new(&to).spawn().map_err(wrong)?;
    }
    Ok(())
}

/// After an update: *Installed apps* in Windows should show the version that is there now.
pub fn refresh() {
    let cur = exe();
    let (to, reg_key) = if same_path(&cur, &home().join("Veyntic.exe")) {
        (home().join("Veyntic.exe"), REMOVE)
    } else if same_path(&cur, &legacy_home().join("smooth.exe")) {
        (legacy_home().join("smooth.exe"), LEGACY_REMOVE)
    } else {
        return;
    };
    if util::reg_text(HKEY_CURRENT_USER, reg_key, "DisplayVersion").is_none() {
        return;
    }
    let size = to.metadata().map(|m| m.len() / 1024).unwrap_or(0) as u32;
    let _ = util::reg_set_text(HKEY_CURRENT_USER, reg_key, "DisplayVersion", env!("CARGO_PKG_VERSION"));
    let _ = util::reg_set_u32(HKEY_CURRENT_USER, reg_key, "EstimatedSize", size);
}

/// Undo all of it. Settings and lists are deleted only when the user says so.
pub fn uninstall() -> Done {
    let ask = |text: &str, kind| unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(APP), kind | MB_SETFOREGROUND) };
    if ask(tr("Remove Smooth from this computer?"), MB_YESNO | MB_ICONQUESTION) != IDYES {
        return Ok(());
    }
    let to = home().join("Veyntic.exe");
    let legacy_to = legacy_home().join("smooth.exe");
    let cur = exe();
    // 若由 Windows 設定點選解除安裝，執行中自身即為目標檔，不對自身呼 stop() 避免死等 6 秒
    if !same_path(&cur, &to) {
        let _ = stop(&to);
    }
    if !same_path(&cur, &legacy_to) {
        let _ = stop(&legacy_to);
    }
    taskbar::restore();
    if claude_undo().is_ok() {
        // Both were only there to give the status line back.
        for f in [earlier_line(), before_us(&claude_settings())] {
            let _ = std::fs::remove_file(f);
        }
    }
    set_autostart(false)?;
    let _ = std::fs::remove_file(shortcut());
    let _ = std::fs::remove_file(legacy_shortcut());
    crate::update::clean_beside(&to);
    crate::update::clean_beside(&legacy_to);
    util::reg_delete_tree(HKEY_CURRENT_USER, REMOVE);
    util::reg_delete_tree(HKEY_CURRENT_USER, LEGACY_REMOVE);
    // 分別檢查 SMOOTH_HOME 與 VEYNTIC_SMOOTH_HOME，避免誤刪使用者以環境變數指向的自訂目錄
    let ext_dir = veyntic_ext::config::ext_data_dir();
    let own_main = std::env::var_os("SMOOTH_HOME").is_none() && util::data_dir().exists();
    let own_ext = std::env::var_os("VEYNTIC_SMOOTH_HOME").is_none() && ext_dir.exists();
    if (own_main || own_ext) && ask(tr("Delete your settings, notes and lists too?"), MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) == IDYES {
        if own_main {
            let _ = std::fs::remove_dir_all(util::data_dir());
        }
        if own_ext {
            let _ = std::fs::remove_dir_all(&ext_dir);
        }
    } else if own_main {
        smooth_core::store::forget(&util::data_dir());
    }
    ask(tr("Smooth has been removed."), MB_OK | MB_ICONINFORMATION);
    if same_path(&cur, &to) || same_path(&cur, &legacy_to) {
        let dir = cur.parent().map(Path::to_path_buf).unwrap_or_else(home);
        let guard_exe = dir.join("veyntic-guard.exe");
        // A running program cannot delete itself, so a command does it a moment later:
        // this file, veyntic-guard.exe, and its folder if nothing else is in it.
        let line = format!(
            "/C ping -n 4 127.0.0.1 >nul & del /q \"{}\" & del /q \"{}\" & rmdir \"{}\"",
            cur.display(),
            guard_exe.display(),
            dir.display()
        );
        Command::new(util::system("cmd.exe")).raw_arg(line).current_dir(std::env::temp_dir()).creation_flags(CREATE_NO_WINDOW.0).spawn().map_err(wrong)?;
    } else {
        let _ = std::fs::remove_file(&to);
        let _ = std::fs::remove_file(home().join("veyntic-guard.exe"));
        let _ = std::fs::remove_dir(home());
        let _ = std::fs::remove_file(&legacy_to);
        let _ = std::fs::remove_file(legacy_home().join("veyntic-guard.exe"));
        let _ = std::fs::remove_dir(legacy_home());
    }
    Ok(())
}

pub fn failed(e: &Error) {
    if std::env::var_os("SMOOTH_TEST").is_some() {
        return eprintln!("{e}");
    }
    unsafe {
        MessageBoxW(None, &HSTRING::from(e.message()), &HSTRING::from(APP), MB_OK | MB_ICONERROR);
    }
}

// Claude Code tells its status line command how much of the limits is used. Being that command
// is the documented way to know, and needs no access to the user's account.

const FLAG: &str = "--claude-statusline";

fn claude_settings() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| folder("USERPROFILE", ".claude")).join("settings.json")
}
/// How the settings of Claude Code were before Smooth first changed them.
fn before_us(settings: &Path) -> PathBuf {
    settings.with_extension("json.before-smooth")
}
/// The status line the user had before, which keeps working.
fn earlier_line() -> PathBuf {
    util::data_dir().join("claude-line.txt")
}
fn read_settings() -> Result<serde_json::Map<String, serde_json::Value>, String> {
    let p = claude_settings();
    match std::fs::read_to_string(&p) {
        Ok(t) if t.trim().is_empty() => Ok(Default::default()),
        Ok(t) => match serde_json::from_str(t.trim_start_matches('\u{feff}')) {
            Ok(serde_json::Value::Object(m)) => Ok(m),
            // Better not to touch a file we do not understand.
            _ => Err(format!("{}: {}", tr("This file cannot be read"), p.display())),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(e) => Err(e.to_string()),
    }
}
fn write_settings(m: serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    let text = serde_json::to_string_pretty(&serde_json::Value::Object(m)).map_err(|e| e.to_string())?;
    write_atomic(&claude_settings(), (text + "\n").as_bytes()).map_err(|e| e.to_string())
}
fn line_of(m: &serde_json::Map<String, serde_json::Value>) -> Option<&str> {
    m.get("statusLine")?.get("command")?.as_str()
}
/// Connected, and to a copy of Smooth that is still there: whoever moves or deletes it can connect again.
pub fn claude_ready() -> bool {
    read_settings().is_ok_and(|m| line_of(&m).is_some_and(|l| l.contains(FLAG) && copy(l).is_none_or(|p| p.is_file())))
}
/// Which copy of Smooth a status line runs. `None` if that is not plain to see: whoever has put a command of their own around it knows better.
fn copy(line: &str) -> Option<&Path> {
    let before = line.split_once(FLAG)?.0.trim();
    let p = before.strip_prefix('"').and_then(|p| p.strip_suffix('"')).unwrap_or(before);
    (Path::new(p).is_absolute() && !p.contains('"') && p.matches(':').count() == 1).then_some(Path::new(p))
}
/// Called only when the user asks for it.
pub fn claude_setup() -> Result<(), String> {
    let mut m = read_settings()?;
    let p = claude_settings();
    if !p.parent().is_some_and(|d| d.is_dir()) {
        return Err(tr("Claude Code was not found on this computer").into());
    }
    match line_of(&m) {
        Some(c) if c.contains(FLAG) => {}
        Some(c) => write_atomic(&earlier_line(), c.as_bytes()).map_err(|e| e.to_string())?,
        None => {
            let _ = std::fs::remove_file(earlier_line());
        }
    }
    let copy = before_us(&p);
    if p.exists() && !copy.exists() {
        std::fs::copy(&p, &copy).map_err(|e| e.to_string())?;
    }
    // Runs in whatever shell Claude Code uses: forward slashes work in all of them; always quote to guard & / () metacharacters.
    let path = util::short_path(&exe()).replace('\\', "/");
    let path = format!("\"{path}\"");
    let mut line = m.get("statusLine").and_then(|l| l.as_object()).cloned().unwrap_or_default();
    line.insert("type".into(), "command".into());
    line.insert("command".into(), format!("{path} {FLAG}").into());
    m.insert("statusLine".into(), line.into());
    write_settings(m)
}
/// Give the user their own status line back, and forget what Claude Code told.
pub fn claude_undo() -> Result<(), String> {
    let _ = std::fs::remove_file(crate::jobs::claude_file());
    let mut m = read_settings()?;
    if !line_of(&m).is_some_and(|c| c.contains(FLAG)) {
        return Ok(());
    }
    match std::fs::read_to_string(earlier_line()) {
        Ok(c) => m["statusLine"]["command"] = c.into(),
        Err(_) => {
            m.shift_remove("statusLine");
        }
    }
    write_settings(m)
}

/// Windows would look in its own folder first and find the `bash` of its Linux subsystem there.
fn git_bash() -> Option<PathBuf> {
    let windows = std::env::var("SystemRoot").unwrap_or("C:\\Windows".into()).to_lowercase();
    let path = std::env::var_os("PATH")?;
    let told = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH").map(PathBuf::from);
    let found = std::env::split_paths(&path).filter(|d| {
        let d = d.to_string_lossy().to_lowercase();
        !d.starts_with(&windows) && !d.contains("windowsapps")
    });
    told.into_iter().chain(found.map(|d| d.join("bash.exe"))).find(|p| p.is_file())
}

/// The status line itself: remember the limits, then print what the user's own line prints.
pub fn claude_line() {
    let mut json = String::new();
    let _ = std::io::stdin().read_to_string(&mut json);
    let plan = smooth_core::usage::claude(&json, util::now());
    if plan.is_some() {
        let _ = write_atomic(&crate::jobs::claude_file(), json.as_bytes());
    }
    if let Ok(line) = std::fs::read_to_string(earlier_line()) {
        let bash = (std::env::var_os("MSYSTEM").is_some() || std::env::var_os("SHELL").is_some()).then(git_bash).flatten();
        let args = if bash.is_some() { &["-c"][..] } else { &["-NoProfile", "-Command"][..] };
        let mut c = Command::new(bash.unwrap_or_else(|| util::system(r"WindowsPowerShell\v1.0\powershell.exe").into()));
        c.args(args).arg(line).stdin(Stdio::piped()).creation_flags(CREATE_NO_WINDOW.0);
        if let Ok(mut p) = c.spawn() {
            if let Some(mut i) = p.stdin.take() {
                let _ = i.write_all(json.as_bytes());
            }
            let _ = p.wait();
            return;
        }
    }
    let v: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
    let ai = smooth_core::config::Config::load(&crate::app::file("config.toml")).ai;
    let what = if ai.count == smooth_core::config::Count::Left { "left" } else { "used" };
    let mut out = v.pointer("/model/display_name").and_then(|m| m.as_str()).unwrap_or("Claude").to_string();
    for w in plan.iter().flat_map(|p| &p.windows) {
        out += &format!(" · {} {:.0}% {what}", if w.length < 86400 { "5h" } else { "7d" }, ai.shown(w.used / 100.0) * 100.0);
    }
    println!("{out}");
}

#[cfg(test)]
mod tests {
    use super::copy;
    use std::path::Path;

    #[test]
    fn knows_which_copy_a_status_line_runs() {
        assert_eq!(copy("C:/Apps/smooth.exe --claude-statusline"), Some(Path::new("C:/Apps/smooth.exe")));
        assert_eq!(copy("\"C:/My Apps/smooth.exe\" --claude-statusline"), Some(Path::new("C:/My Apps/smooth.exe")));
        for own in [
            "bash -c 'C:/Apps/smooth.exe --claude-statusline | head -1'",
            "& \"C:/Apps/smooth.exe\" --claude-statusline",
            "C:/wrap.exe C:/Apps/smooth.exe --claude-statusline",
            "~/smooth.exe --claude-statusline",
            "ccusage statusline",
        ] {
            assert_eq!(copy(own), None, "{own}");
        }
    }

    #[test]
    fn compares_windows_paths_case_insensitively() {
        assert!(super::same_path(
            Path::new(r"C:\Users\Demo\AppData\Local\Programs\Veyntic\Veyntic.exe"),
            Path::new(r"c:\users\demo\appdata\local\programs\veyntic\veyntic.exe")
        ));
    }
}
