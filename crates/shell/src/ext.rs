//! Veyntic 擴充整合控制器（`ext.rs`）
//! 集中管理：
//! - 主面板「工具」分頁與「擴充與規則」設定頁的所有動作（`ExtAct`）與欄位提交
//! - 視窗「預設覆蓋＋特定軟體例外不覆蓋」零輪詢事件驅動判定（串接 `veyntic_sys::window_rules`）
//! - 跨裝置快傳（Web Drop + LocalSend v2）、智慧省電（SmartPower）、即時字幕（Gemini Live）與雙軌更新
//! - 原生 Win32 `IFileOpenDialog` 選檔／選資料夾
use crate::app::{App, Tick};
use crate::jobs::Msg;
use crate::state::*;
use crate::views::topic;
use crate::win;
use smooth_core::edit::TextBox;
use smooth_platform::{util, wins};
use std::path::PathBuf;
use std::sync::Arc;
use veyntic_ext::config::{self, NonOverlayMode};
use veyntic_ext::power::EppProfile;
use veyntic_ext::transfer::{TransferConfig, TransferSnapshot};
use veyntic_ext::translate::TranslateConfig;
use veyntic_ext::updater::{self, UpdateCheckResult};
use veyntic_ext::window_rules::{self, PixelRect, RetreatAction, VisibleWindowInfo};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsZoomed};

/// 從完整路徑擷取小寫執行檔名（例如 `C:\...\Code.exe` → `code.exe`）。
pub fn exe_basename_lower(path: &str) -> String {
    window_rules::normalize_exe_name(path).to_ascii_lowercase()
}

fn to_ui_mode(m: NonOverlayMode) -> NonOverlayModeUi {
    match m {
        NonOverlayMode::AutoHideSlideOut => NonOverlayModeUi::AutoHideSlideOut,
        NonOverlayMode::BehindWindow => NonOverlayModeUi::BehindWindow,
    }
}

fn from_ui_mode(m: NonOverlayModeUi) -> NonOverlayMode {
    match m {
        NonOverlayModeUi::AutoHideSlideOut => NonOverlayMode::AutoHideSlideOut,
        NonOverlayModeUi::BehindWindow => NonOverlayMode::BehindWindow,
    }
}

fn to_epp_profile(p: EppPreset) -> EppProfile {
    match p {
        EppPreset::Eco => EppProfile::Eco,
        EppPreset::Balanced => EppProfile::Balanced,
        EppPreset::Performance => EppProfile::Performance,
    }
}

fn from_epp_profile(p: EppProfile) -> EppPreset {
    match p {
        EppProfile::Eco => EppPreset::Eco,
        EppProfile::Balanced => EppPreset::Balanced,
        EppProfile::Performance => EppPreset::Performance,
    }
}

/// 取得視窗實際可見外框（優先 `DWMWA_EXTENDED_FRAME_BOUNDS`，失敗時退回 `GetWindowRect`）。
fn window_bounds(h: isize) -> Option<PixelRect> {
    let hw = util::hwnd(h);
    let mut r = RECT::default();
    let ok = unsafe { DwmGetWindowAttribute(hw, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as _, size_of::<RECT>() as u32).is_ok() }
        || unsafe { GetWindowRect(hw, &mut r).is_ok() };
    ok.then_some(PixelRect::new(r.left, r.top, r.right, r.bottom))
}

/// 透過系統原生 `IFileOpenDialog` 選擇檔案或資料夾。
pub fn pick_path_dialog(folder: bool) -> Option<PathBuf> {
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> windows::core::Result<PathBuf> {
            let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let mut opts = dlg.GetOptions()?;
            opts |= FOS_FORCEFILESYSTEM;
            if folder {
                opts |= FOS_PICKFOLDERS;
            }
            dlg.SetOptions(opts)?;
            dlg.Show(None)?;
            let item = dlg.GetResult()?;
            let raw = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let s = util::take(raw);
            Ok(PathBuf::from(s))
        })();
        if init.is_ok() {
            CoUninitialize();
        }
        result.ok().filter(|p| !p.as_os_str().is_empty())
    }
}

impl App {
    /// 啟動時載入 `%LOCALAPPDATA%\VeynticSmooth\ext-settings.json`、檢查 DPAPI 金鑰（含 v2 遷移）並排程背景更新檢查。
    pub fn init_ext(&mut self) {
        let s = self.ext_rt.settings.clone();
        self.st.cfg.alerts.pill_lock_height_on_notify = s.pill_lock_height_on_notify;
        self.st.ext.non_overlay_rules = s.non_overlay_rules.clone();
        self.st.ext.non_overlay_mode = to_ui_mode(s.non_overlay_mode);
        self.st.ext.power_protected_exes = s.power_protected_processes.clone();
        self.st.ext.transfer_receive_dir = s
            .transfer_save_dir
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.st.ext.transfer_alias = if s.transfer_device_name.trim().is_empty() {
            "Veyntic PC".into()
        } else {
            s.transfer_device_name.clone()
        };
        self.st.ext.translate_model = s.translate_model.clone();
        self.st.ext.translate_target_lang = s.translate_target_lang.clone();
        self.st.ext.update_auto_check = s.auto_check_updates;
        // 自動檢查 DPAPI 金鑰（首次啟動若偵測到舊版 %LOCALAPPDATA%\Nexora\gemini.key 會自動安全遷移）
        self.st.ext.translate_has_api_key = config::has_gemini_api_key();

        self.st.drafts.insert(Field::GeminiModel, TextBox::new(&self.st.ext.translate_model));
        self.st.drafts.insert(Field::TransferAlias, TextBox::new(&self.st.ext.transfer_alias));

        // 同步 SmartPower 初始狀態（含啟動時殘留 Undo 自動復原結果）
        self.sync_power_snapshot();
        self.sync_non_overlay_follow();
        self.refresh_open_windows_for_rules();

        // 若啟用自動檢查更新，啟動延遲 8 秒於背景檢查 channels.v3_rust（不阻塞啟動）
        if s.auto_check_updates && !self.run.hands_off {
            let link = self.link.clone();
            let custom_url = (!s.update_manifest_url.trim().is_empty()).then(|| s.update_manifest_url.clone());
            updater::spawn_delayed_check(8, custom_url, move |res| {
                link.send(Msg::ExtUpdateChecked(res));
            });
        }
    }

    /// 退出前安全關閉所有擴充背景服務並強制還原 SmartPower。
    pub fn shutdown_ext(&mut self) {
        self.ext_rt.shutdown();
    }

    /// 按需排程下一次 `Tick::ExtPoll`；若無任何擴充背景服務運行，保持零輪詢、零耗能。
    fn ensure_ext_poll(&mut self) {
        if self.ext_rt.any_service_active() {
            self.after(Tick::ExtPoll, 1000);
        } else {
            self.cancel(Tick::ExtPoll);
        }
    }

    /// 每秒同步正在運行中的擴充背景服務狀態（快傳裝置／收檔請求、SmartPower tick、即時字幕狀態）。
    pub fn poll_ext(&mut self) {
        if !self.ext_rt.any_service_active() {
            return;
        }
        let protected = self.ext_rt.settings.power_protected_processes.clone();
        if let Ok(mut p) = self.ext_rt.power.lock() {
            p.tick(&protected);
        }
        self.sync_power_snapshot();

        let transfer_snap = self.ext_rt.transfer.lock().ok().and_then(|t| t.is_running().then(|| t.snapshot()));
        if let Some(snap) = transfer_snap {
            self.apply_transfer_snapshot(snap);
        }

        if self.ext_rt.translate.running {
            let snap = self.ext_rt.translate.snapshot();
            self.st.ext.translate_running = snap.active;
            self.st.ext.translate_adjusting_pos = snap.edit_position_mode;
            if let Some(err) = snap.last_error {
                self.st.ext.translate_status = err;
            } else if !snap.status_message.is_empty() {
                self.st.ext.translate_status = snap.status_message;
            }
        }

        self.dirty |= topic::VIEW;
        self.ensure_ext_poll();
    }

    fn sync_power_snapshot(&mut self) {
        if let Ok(p) = self.ext_rt.power.lock() {
            let st = p.status();
            self.st.ext.power_auto_enabled = st.auto_epp_enabled;
            self.st.ext.power_bg_throttle = st.auto_bg_throttle_enabled;
            self.st.ext.power_epp_mode = from_epp_profile(st.profile);
            self.st.ext.power_epp_value = st.current_epp.map(|v| v.min(100) as u8);
            self.st.ext.power_throttled_count = st.lowered_process_count;
            self.st.ext.power_status = st.last_message;
        }
    }

    fn apply_transfer_snapshot(&mut self, snap: TransferSnapshot) {
        let had_pending = self.st.ext.pending_incoming.as_ref().map(|p| p.session_id.clone());
        self.st.ext.transfer_running = snap.active;
        self.st.ext.transfer_url = snap.webdrop_url;
        self.st.ext.transfer_pin = snap.pairing_code;
        self.st.ext.transfer_qr = snap.qr_matrix.map(|q| (q.size, q.modules));
        self.st.ext.transfer_peers = snap
            .peers
            .into_iter()
            .map(|p| TransferPeerUi { id: p.fingerprint, alias: p.alias, ip: p.ip, port: p.port })
            .collect();
        self.st.ext.pending_incoming = snap.pending_requests.into_iter().next().map(|req| IncomingTransferUi {
            session_id: req.request_id,
            sender: req.sender_alias,
            summary: req.summary,
        });
        if snap.active {
            self.st.ext.transfer_status = format!("Web Drop {} · 區網 {} 台裝置", snap.lan_ip, self.st.ext.transfer_peers.len());
        } else {
            self.st.ext.transfer_status = "未啟動（待機零耗能）".into();
        }
        // 有新的 LocalSend 傳入請求時，透過鎖高通知膠囊即時提示使用者
        if let Some(inc) = self.st.ext.pending_incoming.clone() {
            if had_pending.as_deref() != Some(inc.session_id.as_str()) {
                self.say("跨裝置快傳", &format!("{} 想傳送：{}", inc.sender, inc.summary));
            }
        }
    }

    /// 掃描目前桌面上可見的應用程式視窗清單，供設定頁「一鍵勾選加入例外名單」使用。
    pub fn refresh_open_windows_for_rules(&mut self) {
        let apps = window_rules::list_open_window_apps();
        self.st.ext.running_window_exes = apps
            .into_iter()
            .map(|w| (w.exe_name.to_ascii_lowercase(), w.title))
            .collect();
        self.dirty |= topic::VIEW;
    }

    /// 針對每個螢幕評估「特定軟體例外不覆蓋」規則，由 `look_around()` 零輪詢事件驅動呼叫。
    pub fn apply_non_overlay_rules(&mut self, front: isize, behind: &[isize]) {
        let rules = self.ext_rt.settings.non_overlay_rules.clone();
        let mode = self.ext_rt.settings.non_overlay_mode;
        let tray_busy = self.in_tray_menu();

        if rules.is_empty() {
            if !tray_busy {
                for s in &mut self.screens {
                    s.make_way(0);
                }
            }
            return;
        }

        // 將 Smooth 已維護的可見視窗清單轉成 `VisibleWindowInfo`（零額外 EnumWindows 開銷）
        let visible: Vec<VisibleWindowInfo> = self
            .st
            .wins
            .iter()
            .filter(|w| !w.minimized && !behind.contains(&w.hwnd) && !w.exe.is_empty())
            .filter_map(|w| {
                let bounds = window_bounds(w.hwnd)?;
                Some(VisibleWindowInfo {
                    hwnd: w.hwnd,
                    pid: w.pid,
                    exe_name: window_rules::normalize_exe_name(&w.exe),
                    title: w.title.clone(),
                    bounds,
                    is_maximized: unsafe { IsZoomed(util::hwnd(w.hwnd)).as_bool() },
                    is_foreground: w.hwnd == front,
                })
            })
            .collect();

        let decisions: Vec<(usize, isize, RetreatAction)> = self
            .screens
            .iter()
            .enumerate()
            .map(|(idx, s)| {
                let m = &s.m;
                let mon_rect = PixelRect::new(m.x, m.y, m.x + m.w, m.y + m.h);
                let (bl, bt, br, bb) = s.area(&self.st);
                let bar_rect = PixelRect::new(bl, bt, br, bb);
                let action = window_rules::evaluate_window_retreat_pure(&visible, mon_rect, bar_rect, &rules, mode);
                (idx, m.id, action)
            })
            .collect();

        for (idx, screen_id, action) in decisions {
            match action {
                RetreatAction::AutoHideSlideOut => {
                    if !self.reached.contains(&screen_id) {
                        self.reached.push(screen_id);
                    }
                    if !tray_busy {
                        self.screens[idx].make_way(0);
                    }
                }
                RetreatAction::BehindWindow { target_hwnd } => {
                    if !tray_busy {
                        self.screens[idx].make_way(target_hwnd);
                    }
                }
                RetreatAction::None => {
                    if !tray_busy {
                        self.screens[idx].make_way(0);
                    }
                }
            }
        }
    }

    /// 處理背景更新檢查結果。
    pub fn on_ext_update_checked(&mut self, res: UpdateCheckResult) {
        self.st.ext.update_checking = false;
        match res {
            UpdateCheckResult::UpToDate { current_version, .. } => {
                self.ext_rt.available_release = None;
                self.st.ext.update_available_ver = None;
                self.st.ext.update_download_url = None;
                self.st.ext.update_sha256 = None;
                self.st.ext.update_status = format!("v{current_version} 已是最新版本");
            }
            UpdateCheckResult::Available { release, .. } => {
                self.st.ext.update_available_ver = Some(release.version.clone());
                self.st.ext.update_notes = release.changelog.clone();
                self.st.ext.update_download_url = Some(release.download_url.clone());
                self.st.ext.update_sha256 = Some(release.sha256.clone());
                self.st.ext.update_status = format!("發現新版本 v{}，點擊即可原地更新", release.version);
                self.say("發現新版本", &format!("Veyntic Smooth v{} 已就緒", release.version));
                self.ext_rt.available_release = Some(release);
            }
            UpdateCheckResult::Error(e) => {
                self.st.ext.update_status = format!("檢查失敗：{e}");
            }
        }
        self.dirty |= topic::VIEW | topic::UPDATE;
    }

    pub fn on_ext_update_failed(&mut self, err: String) {
        self.st.ext.update_downloading = false;
        self.st.ext.update_status = err.clone();
        self.say("更新失敗", &err);
        self.dirty |= topic::VIEW | topic::UPDATE;
    }

    pub fn on_ext_transfer_sent(&mut self, res: Result<String, String>) {
        match res {
            Ok(msg) => self.say("跨裝置快傳", &msg),
            Err(err) => self.say("傳送失敗", &err),
        }
        self.dirty |= topic::VIEW;
    }

    fn build_transfer_config(&self) -> TransferConfig {
        let mut cfg = TransferConfig::default();
        if !self.ext_rt.settings.transfer_device_name.trim().is_empty() {
            cfg.device_name = self.ext_rt.settings.transfer_device_name.clone();
        }
        if let Some(dir) = &self.ext_rt.settings.transfer_save_dir {
            cfg.receive_dir = dir.clone();
        }
        cfg
    }

    /// 處理主面板「工具」分頁與設定頁的 `ExtAct`。
    pub fn handle_ext_act(&mut self, act: ExtAct) {
        match act {
            ExtAct::ToggleTransfer => {
                let running = self.ext_rt.transfer.lock().map(|t| t.is_running()).unwrap_or(false);
                if running {
                    if let Ok(mut t) = self.ext_rt.transfer.lock() {
                        t.stop();
                    }
                    self.st.ext.transfer_running = false;
                    self.st.ext.transfer_qr_open = false;
                    self.st.ext.transfer_peers_open = false;
                    self.st.ext.transfer_qr = None;
                    self.st.ext.transfer_peers.clear();
                    self.st.ext.pending_incoming = None;
                    self.st.ext.transfer_status = "未啟動（待機零耗能）".into();
                } else {
                    let tcfg = self.build_transfer_config();
                    let started: Option<Result<TransferSnapshot, String>> = self.ext_rt.transfer.lock().ok().map(|mut t| {
                        t.update_config(tcfg);
                        t.start()
                    });
                    match started {
                        Some(Ok(snap)) => {
                            self.apply_transfer_snapshot(snap);
                            self.st.ext.transfer_qr_open = true;
                        }
                        Some(Err(e)) => {
                            self.st.ext.transfer_status = format!("啟動失敗：{e}");
                            self.say("跨裝置快傳", &e);
                        }
                        None => {}
                    }
                }
                self.ensure_ext_poll();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleTransferQr => {
                self.st.ext.transfer_qr_open ^= true;
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleTransferPeers => {
                if !self.st.ext.transfer_running {
                    self.handle_ext_act(ExtAct::ToggleTransfer);
                }
                self.st.ext.transfer_peers_open ^= true;
                self.dirty |= topic::VIEW;
            }
            ExtAct::CopyTransferUrl => {
                if !self.st.ext.transfer_url.is_empty() {
                    let url = self.st.ext.transfer_url.clone();
                    self.copy(&url);
                    self.say("已複製快傳網址", &url);
                }
            }
            ExtAct::OpenReceiveFolder => {
                let dir = self
                    .ext_rt
                    .settings
                    .transfer_save_dir
                    .clone()
                    .unwrap_or_else(|| TransferConfig::default().receive_dir);
                let _ = std::fs::create_dir_all(&dir);
                let _ = util::open(&dir.to_string_lossy());
            }
            ExtAct::PickReceiveFolder => {
                if let Some(p) = pick_path_dialog(true) {
                    self.ext_rt.settings.transfer_save_dir = Some(p.clone());
                    self.ext_rt.save_settings();
                    self.st.ext.transfer_receive_dir = p.to_string_lossy().into_owned();
                    let tcfg = self.build_transfer_config();
                    if let Ok(mut t) = self.ext_rt.transfer.lock() {
                        t.update_config(tcfg);
                    }
                    self.dirty |= topic::VIEW;
                }
            }
            ExtAct::SendFileToPeer(peer_id) => {
                if let Some(file) = pick_path_dialog(false) {
                    let transfer = Arc::clone(&self.ext_rt.transfer);
                    let link = self.link.clone();
                    util::thread("localsend-tx", move || {
                        let res = transfer
                            .lock()
                            .map_err(|_| "快傳服務鎖定失敗".to_string())
                            .and_then(|t| t.send_files_to_peer(&peer_id, &[file]));
                        link.send(Msg::ExtTransferSent(res));
                    });
                    self.say("跨裝置快傳", "正在傳送檔案…");
                }
            }
            ExtAct::AcceptIncoming(sid) => {
                if let Ok(t) = self.ext_rt.transfer.lock() {
                    t.resolve_incoming_request(&sid, true);
                }
                self.st.ext.pending_incoming = None;
                self.dirty |= topic::VIEW;
            }
            ExtAct::RejectIncoming(sid) => {
                if let Ok(t) = self.ext_rt.transfer.lock() {
                    t.resolve_incoming_request(&sid, false);
                }
                self.st.ext.pending_incoming = None;
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleSmartPower => {
                let next = !self.st.ext.power_auto_enabled;
                let res = self.ext_rt.power.lock().ok().map(|mut p| p.set_one_click_auto(next));
                if let Some(Err(e)) = res {
                    self.say("智慧省電", &e);
                }
                self.sync_power_snapshot();
                self.ensure_ext_poll();
                self.dirty |= topic::VIEW;
            }
            ExtAct::RestoreSmartPower => {
                let res = self.ext_rt.power.lock().ok().map(|mut p| p.restore_all());
                match res {
                    Some(Ok(())) => self.say("智慧省電", "已完成全還原"),
                    Some(Err(e)) => self.say("智慧省電還原異常", &e),
                    None => {}
                }
                self.sync_power_snapshot();
                self.ensure_ext_poll();
                self.dirty |= topic::VIEW;
            }
            ExtAct::SetEppPreset(preset) => {
                let res = self.ext_rt.power.lock().ok().map(|mut p| p.set_epp_profile(to_epp_profile(preset)));
                if let Some(Err(e)) = res {
                    self.say("EPP 調整失敗", &e);
                }
                self.sync_power_snapshot();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleBgThrottle => {
                let next = !self.st.ext.power_bg_throttle;
                let res = self.ext_rt.power.lock().ok().map(|mut p| p.set_auto_bg_throttle(next));
                if let Some(Err(e)) = res {
                    self.say("背景降權失敗", &e);
                }
                self.sync_power_snapshot();
                self.ensure_ext_poll();
                self.dirty |= topic::VIEW;
            }
            ExtAct::RemoveProtectedExe(exe) => {
                self.ext_rt.settings.power_protected_processes.retain(|x| !x.eq_ignore_ascii_case(&exe));
                self.ext_rt.save_settings();
                self.st.ext.power_protected_exes = self.ext_rt.settings.power_protected_processes.clone();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleTranslate => {
                if self.ext_rt.translate.running {
                    self.ext_rt.translate.stop();
                    self.st.ext.translate_running = false;
                    self.st.ext.translate_adjusting_pos = false;
                    self.st.ext.translate_status = "待機中".into();
                } else {
                    match config::load_gemini_api_key() {
                        Ok(Some(api_key)) => {
                            let tcfg = TranslateConfig {
                                model_id: self.ext_rt.settings.translate_model.clone(),
                                target_language_code: self.ext_rt.settings.translate_target_lang.clone(),
                                show_overlay: true,
                                overlay_position: self.ext_rt.settings.translate_overlay_pos,
                            };
                            let on_pos = Arc::new(|x: i32, y: i32| {
                                let mut s = config::load_settings();
                                s.translate_overlay_pos = Some((x, y));
                                let _ = config::save_settings(&s);
                            });
                            match self.ext_rt.translate.start(&api_key, tcfg, Some(on_pos)) {
                                Ok(()) => {
                                    self.st.ext.translate_running = true;
                                    self.st.ext.translate_status = "正在連線 Gemini Live…".into();
                                }
                                Err(e) => {
                                    self.st.ext.translate_status = e.clone();
                                    self.say("即時字幕啟動失敗", &e);
                                }
                            }
                        }
                        Ok(None) => {
                            self.st.ext.translate_key_open = true;
                            self.set_field(Some(Field::GeminiApiKey));
                            self.say("即時字幕", "請先設定 Gemini API Key");
                        }
                        Err(e) => {
                            self.say("讀取金鑰失敗", &e);
                        }
                    }
                }
                self.ensure_ext_poll();
                self.dirty |= topic::VIEW;
            }
            ExtAct::SetTranslateLang(lang) => {
                self.ext_rt.settings.translate_target_lang = lang.clone();
                self.ext_rt.save_settings();
                self.st.ext.translate_target_lang = lang;
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleTranslatePos => {
                let next = !self.st.ext.translate_adjusting_pos;
                self.st.ext.translate_adjusting_pos = next;
                self.ext_rt.translate.set_edit_position_mode(next);
                self.dirty |= topic::VIEW;
            }
            ExtAct::ResetTranslatePos => {
                self.st.ext.translate_adjusting_pos = false;
                self.ext_rt.settings.translate_overlay_pos = None;
                self.ext_rt.save_settings();
                self.ext_rt.translate.set_edit_position_mode(false);
                self.ext_rt.translate.reset_overlay_position();
                self.say("即時字幕", "已重置懸浮字幕條位置");
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleTranslateKeyBox => {
                self.st.ext.translate_key_open ^= true;
                if self.st.ext.translate_key_open {
                    self.st.drafts.insert(Field::GeminiApiKey, TextBox::default());
                    self.set_field(Some(Field::GeminiApiKey));
                } else if self.st.field == Some(Field::GeminiApiKey) {
                    self.set_field(None);
                }
                self.dirty |= topic::VIEW;
            }
            ExtAct::ClearApiKey => {
                let _ = config::save_gemini_api_key("");
                self.st.ext.translate_has_api_key = false;
                self.st.drafts.insert(Field::GeminiApiKey, TextBox::default());
                self.say("即時字幕", "已清除本機加密金鑰");
                self.dirty |= topic::VIEW;
            }
            ExtAct::CheckUpdate => {
                self.st.ext.update_checking = true;
                self.st.ext.update_status = "正在檢查最新版本…".into();
                let link = self.link.clone();
                let custom_url = (!self.ext_rt.settings.update_manifest_url.trim().is_empty())
                    .then(|| self.ext_rt.settings.update_manifest_url.clone());
                updater::spawn_delayed_check(0, custom_url, move |res| {
                    link.send(Msg::ExtUpdateChecked(res));
                });
                self.dirty |= topic::VIEW | topic::UPDATE;
            }
            ExtAct::ApplyUpdate => {
                let Some(release) = self.ext_rt.available_release.clone() else {
                    self.handle_ext_act(ExtAct::CheckUpdate);
                    return;
                };
                self.st.ext.update_downloading = true;
                self.st.ext.update_status = format!("正在下載 v{} 並驗證 SHA-256…", release.version);
                let link = self.link.clone();
                util::thread("veyntic-update", move || {
                    let res = updater::prepare_and_launch_update(
                        &release,
                        |_, _| {},
                        || {
                            veyntic_ext::emergency_restore();
                        },
                        || {
                            let _ = win::call(win::Call::Quit);
                        },
                    );
                    if let Err(e) = res {
                        link.send(Msg::ExtUpdateFailed(e));
                    }
                });
                self.dirty |= topic::VIEW | topic::UPDATE;
            }
            ExtAct::ToggleAutoUpdate => {
                self.ext_rt.settings.auto_check_updates ^= true;
                self.ext_rt.save_settings();
                self.st.ext.update_auto_check = self.ext_rt.settings.auto_check_updates;
                self.dirty |= topic::VIEW;
            }
            ExtAct::RollbackToV2 => {
                self.say("版本切換", "正在準備切回 v2 原架構穩定版…");
                let custom_url = (!self.ext_rt.settings.update_manifest_url.trim().is_empty())
                    .then(|| self.ext_rt.settings.update_manifest_url.clone());
                let link = self.link.clone();
                util::thread("veyntic-rollback-v2", move || {
                    let res = updater::switch_to_v2_stable(
                        custom_url.as_deref(),
                        |_, _| {},
                        || {
                            veyntic_ext::emergency_restore();
                        },
                        || {
                            let _ = win::call(win::Call::Quit);
                        },
                    );
                    if let Err(e) = res {
                        link.send(Msg::ExtUpdateFailed(e));
                    }
                });
            }
            ExtAct::ToggleNonOverlayExe(exe) => {
                if window_rules::matches_non_overlay_rule(&exe, &self.ext_rt.settings.non_overlay_rules) {
                    window_rules::remove_non_overlay_rule(&mut self.ext_rt.settings.non_overlay_rules, &exe);
                } else {
                    window_rules::add_non_overlay_rule(&mut self.ext_rt.settings.non_overlay_rules, &exe);
                }
                self.ext_rt.save_settings();
                self.st.ext.non_overlay_rules = self.ext_rt.settings.non_overlay_rules.clone();
                self.sync_non_overlay_follow();
                self.look_around();
                self.dirty |= topic::VIEW;
            }
            ExtAct::RemoveNonOverlayExe(exe) => {
                window_rules::remove_non_overlay_rule(&mut self.ext_rt.settings.non_overlay_rules, &exe);
                self.ext_rt.save_settings();
                self.st.ext.non_overlay_rules = self.ext_rt.settings.non_overlay_rules.clone();
                self.sync_non_overlay_follow();
                self.look_around();
                self.dirty |= topic::VIEW;
            }
            ExtAct::SetNonOverlayMode(mode) => {
                self.ext_rt.settings.non_overlay_mode = from_ui_mode(mode);
                self.ext_rt.save_settings();
                self.st.ext.non_overlay_mode = mode;
                self.look_around();
                self.dirty |= topic::VIEW;
            }
            ExtAct::RefreshOpenWindows => {
                self.refresh_open_windows_for_rules();
            }
            ExtAct::TogglePillLockHeight => {
                let next = !self.st.cfg.alerts.pill_lock_height_on_notify;
                self.ext_rt.settings.pill_lock_height_on_notify = next;
                self.ext_rt.save_settings();
                self.set(move |c| c.alerts.pill_lock_height_on_notify = next);
            }
        }
    }

    /// 若例外不覆蓋名單非空，確保開啟 `wins::FOLLOW` 零輪詢視窗移動／最大化事件監聽。
    pub fn sync_non_overlay_follow(&self) {
        if !self.ext_rt.settings.non_overlay_rules.is_empty() {
            wins::FOLLOW.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// 處理擴充輸入欄位按 Enter / 儲存鍵的提交。
    pub fn submit_ext_field(&mut self, f: Field) {
        let text = self.st.draft(f).trim().to_string();
        match f {
            Field::GeminiApiKey => {
                if !text.is_empty() {
                    match config::save_gemini_api_key(&text) {
                        Ok(()) => {
                            self.st.ext.translate_has_api_key = true;
                            self.st.ext.translate_key_open = false;
                            self.say("即時字幕", "API Key 已透過 Windows DPAPI 加密儲存");
                        }
                        Err(e) => self.say("儲存金鑰失敗", &e),
                    }
                    // 立即清空輸入框緩衝，記憶體不殘留明文
                    self.st.drafts.insert(Field::GeminiApiKey, TextBox::default());
                    self.set_field(None);
                    self.dirty |= topic::VIEW | topic::EDIT;
                }
            }
            Field::GeminiModel => {
                if !text.is_empty() {
                    self.ext_rt.settings.translate_model = text.clone();
                    self.ext_rt.save_settings();
                    self.st.ext.translate_model = text;
                    self.set_field(None);
                    self.dirty |= topic::VIEW;
                }
            }
            Field::NonOverlayExe => {
                if window_rules::add_non_overlay_rule(&mut self.ext_rt.settings.non_overlay_rules, &text) {
                    self.ext_rt.save_settings();
                    self.st.ext.non_overlay_rules = self.ext_rt.settings.non_overlay_rules.clone();
                    self.sync_non_overlay_follow();
                    self.look_around();
                }
                self.st.drafts.insert(Field::NonOverlayExe, TextBox::default());
                self.set_field(None);
                self.dirty |= topic::VIEW | topic::EDIT;
            }
            Field::PowerProtectExe => {
                let norm = exe_basename_lower(&text);
                if !norm.is_empty() && !self.ext_rt.settings.power_protected_processes.iter().any(|r| r.eq_ignore_ascii_case(&norm)) {
                    self.ext_rt.settings.power_protected_processes.push(norm);
                    self.ext_rt.save_settings();
                    self.st.ext.power_protected_exes = self.ext_rt.settings.power_protected_processes.clone();
                }
                self.st.drafts.insert(Field::PowerProtectExe, TextBox::default());
                self.set_field(None);
                self.dirty |= topic::VIEW | topic::EDIT;
            }
            Field::TransferAlias => {
                if !text.is_empty() {
                    self.ext_rt.settings.transfer_device_name = text.clone();
                    self.ext_rt.save_settings();
                    self.st.ext.transfer_alias = text;
                    let tcfg = self.build_transfer_config();
                    if let Ok(mut t) = self.ext_rt.transfer.lock() {
                        t.update_config(tcfg);
                    }
                    self.set_field(None);
                    self.dirty |= topic::VIEW;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_basename_normalizes_case_and_path() {
        assert_eq!(exe_basename_lower(r"C:\Program Files\App\Code.EXE"), "code.exe");
        assert_eq!(exe_basename_lower("  EXCEL.exe "), "excel.exe");
    }
}
