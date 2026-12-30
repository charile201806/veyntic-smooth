//! Veyntic 擴充整合控制器（`ext.rs`）
//! 集中管理：
//! - 主面板「工具」分頁與「擴充與規則」設定頁的所有動作（`ExtAct`）與欄位提交
//! - 視窗「預設覆蓋＋特定軟體例外不覆蓋」零輪詢事件驅動判定（串接 `veyntic_sys::window_rules`）
//! - 跨裝置快傳（Web Drop + LocalSend v2）、智慧省電（SmartPower）、即時字幕（Gemini Live）與雙軌更新
//! - 原生 Win32 `IFileOpenDialog` 選檔／選資料夾
use crate::app::{App, Tick};
use crate::jobs::{ExtPickKind, Msg};
use crate::state::*;
use crate::views::topic;
use crate::win;
use smooth_core::edit::TextBox;
use smooth_core::stash::StashKind;
use smooth_platform::{clipboard, util};
use std::path::PathBuf;
use std::sync::Arc;
use veyntic_ext::ai_quota;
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
            veyntic_ext::transfer::default_device_name()
        } else {
            s.transfer_device_name.clone()
        };
        self.st.ext.transfer_convert_heic_to_jpg = s.transfer_convert_heic_to_jpg;
        self.st.ext.translate_model = s.translate_model.clone();
        self.st.ext.translate_target_lang = s.translate_target_lang.clone();
        self.st.ext.update_auto_check = s.auto_check_updates;
        self.st.ext.suppress_windows_toast_banners = s.suppress_windows_toast_banners;
        self.st.ext.music_lyrics_enabled = s.music_lyrics_enabled;
        self.st.ext.show_antigravity_quota = s.show_antigravity_quota;
        // 載入 Antigravity 本機配額狀態並偵測官方 agy CLI 版本（絕不探測未公開連接埠）
        let agy_data = ai_quota::load_antigravity_quota();
        self.st.ext.antigravity_used_pct = agy_data.primary_window().map(|w| w.used_percent().round() as u32).unwrap_or(0);
        self.st.ext.antigravity_cli_version = ai_quota::detect_agy_cli_version();
        // 自動檢查 DPAPI 金鑰（首次啟動若偵測到舊版 %LOCALAPPDATA%\Nexora\gemini.key 會自動安全遷移）
        self.st.ext.translate_has_api_key = config::has_gemini_api_key();

        self.st.drafts.insert(Field::GeminiModel, TextBox::new(&self.st.ext.translate_model));
        self.st.drafts.insert(Field::TransferAlias, TextBox::new(&self.st.ext.transfer_alias));

        // 同步 SmartPower 初始狀態（含啟動時殘留 Undo 自動復原結果）
        self.sync_power_snapshot();
        self.sync_non_overlay_follow();
        self.refresh_open_windows_for_rules();
        if s.music_lyrics_enabled {
            self.ensure_ext_poll();
        }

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
    /// 僅在狀態實際變動時標記 `topic::VIEW`，避免待機或歌詞開關開啟時每秒全工作列空轉重繪。
    pub fn poll_ext(&mut self) {
        if !self.ext_rt.any_service_active() {
            if self.st.ext.translate_running {
                self.st.ext.translate_running = false;
                self.st.ext.translate_adjusting_pos = false;
                self.dirty |= topic::VIEW;
            }
            return;
        }
        let mut changed = false;
        let protected = self.ext_rt.settings.power_protected_processes.clone();
        if let Ok(mut p) = self.ext_rt.power.lock() {
            p.tick(&protected);
        }
        changed |= self.sync_power_snapshot();

        let transfer_poll = self
            .ext_rt
            .transfer
            .lock()
            .ok()
            .and_then(|t| t.is_running().then(|| (t.snapshot(), t.take_new_received())));
        if let Some((snap, (new_web, new_lan))) = transfer_poll {
            changed |= self.apply_transfer_snapshot(snap);
            for ev in new_web {
                if let Some(txt) = ev.text_content {
                    self.copy_received_text(txt);
                    self.say_bg("收到快傳文字（已自動複製）", &format!("來自 {}：{}", ev.sender, ev.summary));
                } else {
                    self.say_bg("收到快傳檔案", &format!("來自 {}：{}", ev.sender, ev.summary));
                }
                changed = true;
            }
            for item in new_lan {
                if let Some(txt) = item.text_content {
                    self.copy_received_text(txt);
                    self.say_bg("收到 LocalSend 文字（已自動複製）", &format!("來自 {}：{}", item.sender, item.summary));
                } else {
                    self.say_bg("收到 LocalSend 檔案", &format!("來自 {}：{}", item.sender, item.summary));
                }
                changed = true;
            }
        }

        if self.ext_rt.translate.running || self.st.ext.translate_running {
            let snap = self.ext_rt.translate.snapshot();
            let active = self.ext_rt.translate.is_active();
            if self.st.ext.translate_running != active {
                self.st.ext.translate_running = active;
                changed = true;
            }
            if !active && self.ext_rt.translate.running {
                // 背景音訊或 WebSocket 因錯誤結束時，自動清理控制器狀態並停止輪詢
                self.ext_rt.translate.stop();
            }
            if self.st.ext.translate_adjusting_pos != snap.edit_position_mode {
                self.st.ext.translate_adjusting_pos = snap.edit_position_mode;
                changed = true;
            }
            let next_status = if let Some(err) = snap.last_error {
                err
            } else if !snap.status_message.is_empty() {
                snap.status_message
            } else if !active {
                "待機中".to_string()
            } else {
                self.st.ext.translate_status.clone()
            };
            if self.st.ext.translate_status != next_status {
                self.st.ext.translate_status = next_status;
                changed = true;
            }
        }

        // 同步播放音樂即時歌詞（僅在開啟開關且有正在播放的曲目時更新）
        if self.ext_rt.settings.music_lyrics_enabled {
            if let Some(track) = &self.st.track {
                self.ext_rt.lyrics.update_media(&track.title, &track.artist, track.playing, track.now(), track.duration);
                let next_line = self
                    .ext_rt
                    .lyrics
                    .current_lyric()
                    .map(|l| l.primary)
                    .unwrap_or_default();
                if next_line != self.st.ext.current_lyric_line {
                    self.st.ext.current_lyric_line = next_line;
                    self.dirty |= topic::MEDIA;
                }
            } else if !self.st.ext.current_lyric_line.is_empty() {
                self.st.ext.current_lyric_line.clear();
                self.dirty |= topic::MEDIA;
            }
        }

        if changed {
            self.dirty |= topic::VIEW;
        }
        self.ensure_ext_poll();
    }

    /// 供背景事件（自動更新／快傳收到檔案或請求）發送膠囊通知：遵守請勿打擾、專注模式、遊戲中與「在膠囊列中顯示」設定。
    fn say_bg(&mut self, title: &str, body: &str) {
        if self.st.cfg.alerts.in_pill && !self.quiet() && !self.game {
            self.say(title, body);
        }
    }

    fn sync_power_snapshot(&mut self) -> bool {
        let Ok(p) = self.ext_rt.power.lock() else {
            return false;
        };
        let st = p.status();
        let mode = from_epp_profile(st.profile);
        let epp_val = st.current_epp.map(|v| v.min(100) as u8);
        let mut changed = false;
        if self.st.ext.power_auto_enabled != st.auto_epp_enabled {
            self.st.ext.power_auto_enabled = st.auto_epp_enabled;
            changed = true;
        }
        if self.st.ext.power_bg_throttle != st.auto_bg_throttle_enabled {
            self.st.ext.power_bg_throttle = st.auto_bg_throttle_enabled;
            changed = true;
        }
        if self.st.ext.power_epp_mode != mode {
            self.st.ext.power_epp_mode = mode;
            changed = true;
        }
        if self.st.ext.power_epp_value != epp_val {
            self.st.ext.power_epp_value = epp_val;
            changed = true;
        }
        if self.st.ext.power_throttled_count != st.lowered_process_count {
            self.st.ext.power_throttled_count = st.lowered_process_count;
            changed = true;
        }
        if self.st.ext.power_status != st.last_message {
            self.st.ext.power_status = st.last_message;
            changed = true;
        }
        changed
    }

    /// 將跨裝置快傳收到的文字同時寫入 Windows 系統剪貼簿與 Veyntic 剪貼簿歷史清單。
    fn copy_received_text(&mut self, txt: String) {
        if txt.is_empty() {
            return;
        }
        let clip = clipboard::Clip::Text(txt.clone());
        if !clipboard::write(self.link_host(), &clip) {
            let _ = clipboard::write(0, &clip);
        }
        self.keep(StashKind::Text(txt));
        self.dirty |= topic::LISTS | topic::NOTES | topic::VIEW;
    }

    fn apply_transfer_snapshot(&mut self, snap: TransferSnapshot) -> bool {
        let had_pending = self.st.ext.pending_incoming.as_ref().map(|p| p.session_id.clone());
        let next_peers: Vec<TransferPeerUi> = snap
            .peers
            .into_iter()
            .map(|p| TransferPeerUi { id: p.fingerprint, alias: p.alias, ip: p.ip, port: p.port })
            .collect();
        let next_pending = snap.pending_requests.into_iter().next().map(|req| IncomingTransferUi {
            session_id: req.request_id,
            sender: req.sender_alias,
            summary: req.summary,
        });
        let next_status = if snap.active {
            format!("Web Drop {} · 區網 {} 台裝置", snap.lan_ip, next_peers.len())
        } else {
            "未啟動（待機零耗能）".into()
        };
        let next_qr = snap.qr_matrix.map(|q| (q.size, q.modules));

        let changed = self.st.ext.transfer_running != snap.active
            || self.st.ext.transfer_url != snap.webdrop_url
            || self.st.ext.transfer_pin != snap.pairing_code
            || self.st.ext.transfer_peers.len() != next_peers.len()
            || self.st.ext.transfer_peers.iter().zip(&next_peers).any(|(a, b)| a.id != b.id || a.alias != b.alias || a.ip != b.ip || a.port != b.port)
            || self.st.ext.pending_incoming.as_ref().map(|p| (&p.session_id, &p.summary)) != next_pending.as_ref().map(|p| (&p.session_id, &p.summary))
            || self.st.ext.transfer_status != next_status
            || self.st.ext.transfer_qr.is_some() != next_qr.is_some();

        self.st.ext.transfer_running = snap.active;
        self.st.ext.transfer_url = snap.webdrop_url;
        self.st.ext.transfer_pin = snap.pairing_code;
        if self.st.ext.transfer_qr.is_none() || changed {
            self.st.ext.transfer_qr = next_qr;
        }
        self.st.ext.transfer_peers = next_peers;
        self.st.ext.pending_incoming = next_pending;
        self.st.ext.transfer_status = next_status;
        // 有新的 LocalSend 傳入請求時，透過鎖高通知膠囊即時提示使用者（遵守請勿打擾／遊戲中）
        if let Some(inc) = self.st.ext.pending_incoming.clone() {
            if had_pending.as_deref() != Some(inc.session_id.as_str()) {
                self.say_bg("跨裝置快傳", &format!("{} 想傳送：{}", inc.sender, inc.summary));
            }
        }
        changed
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
                self.say_bg("發現新版本", &format!("Veyntic Smooth v{} 已就緒", release.version));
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

    /// 同步即時字幕懸浮條拖曳後的新座標回主執行緒記憶體設定並落盤，避免後續存檔覆寫遺失。
    pub fn on_ext_translate_pos(&mut self, x: i32, y: i32) {
        self.ext_rt.settings.translate_overlay_pos = Some((x, y));
        self.ext_rt.save_settings();
    }

    /// 於背景執行緒開啟原生選檔／選資料夾對話框，先收起置頂面板避免阻塞主執行緒或被面板遮擋。
    fn spawn_ext_picker(&mut self, folder: bool, kind: ExtPickKind) {
        self.close(false);
        let link = self.link.clone();
        util::thread("ext-file-picker", move || {
            let picked = pick_path_dialog(folder);
            link.send(Msg::ExtPathPicked(kind, picked));
        });
    }

    /// 清除目前「待傳送」暫存內容（若是剪貼簿截圖暫存檔則順手清理）。
    fn clear_staged_transfer(&mut self) {
        if let Some(StagedTransferUi::ClipboardImage { temp_path, .. }) = self.st.ext.staged_transfer.take() {
            let _ = std::fs::remove_file(temp_path);
        }
    }

    /// 處理背景檔案／資料夾選取對話框回傳結果。
    pub fn on_ext_path_picked(&mut self, kind: ExtPickKind, picked: Option<PathBuf>) {
        let Some(path) = picked else {
            return;
        };
        match kind {
            ExtPickKind::ReceiveFolder => {
                self.ext_rt.settings.transfer_save_dir = Some(path.clone());
                self.ext_rt.save_settings();
                self.st.ext.transfer_receive_dir = path.to_string_lossy().into_owned();
                let tcfg = self.build_transfer_config();
                if let Ok(mut t) = self.ext_rt.transfer.lock() {
                    t.update_config(tcfg);
                }
                self.say("跨裝置快傳", &format!("已更新收檔資料夾：{}", self.st.ext.transfer_receive_dir));
                self.dirty |= topic::VIEW;
            }
            ExtPickKind::SendFileToPeer(peer_id) => {
                self.dispatch_localsend_file(peer_id, path);
            }
            ExtPickKind::ShareTransferFile | ExtPickKind::ShareTransferPhoto => {
                let is_photo = matches!(kind, ExtPickKind::ShareTransferPhoto);
                if !self.st.ext.transfer_running {
                    self.handle_ext_act(ExtAct::ToggleTransfer);
                }
                let res = self.ext_rt.transfer.lock().ok().map(|t| {
                    if is_photo {
                        t.share_photo_file(&path, None).map(|_| ())
                    } else {
                        t.add_web_share_file(&path).map(|_| ())
                    }
                });
                let label = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string_lossy().into_owned());
                self.clear_staged_transfer();
                self.st.ext.staged_transfer = Some(StagedTransferUi::File {
                    path: path.to_string_lossy().into_owned(),
                    label: label.clone(),
                    is_photo,
                });
                self.st.ext.transfer_peers_open = true;
                // 若區網已有在線裝置，自動收起 QR 讓目標裝置清單一眼可見
                if !self.st.ext.transfer_peers.is_empty() {
                    self.st.ext.transfer_qr_open = false;
                }
                match res {
                    Some(Ok(())) => self.say("已選好待傳送項目", &format!("「{label}」已就緒，請點選下方裝置傳送")),
                    Some(Err(e)) => self.say("跨裝置快傳", &e),
                    None => {}
                }
                // 選完檔案後自動帶回主面板「工具」分頁，方便直接點選目標手機傳送
                self.st.tab = Tab::Tools;
                self.open(What::Home, None, None);
                self.dirty |= topic::VIEW;
            }
        }
    }

    /// 釋放 `TransferManager` 外層鎖後再於背景執行緒透過 `Arc<LocalSendService>` 傳檔，絕不凍結 UI 主執行緒。
    fn dispatch_localsend_file(&mut self, peer_id: String, file: PathBuf) {
        let handle = self.ext_rt.transfer.lock().ok().and_then(|t| t.localsend_handle());
        let Some(ls) = handle else {
            self.say("傳送失敗", "LocalSend 服務尚未啟動。");
            return;
        };
        let Some(peer) = ls.peers().into_iter().find(|p| p.fingerprint == peer_id) else {
            self.say("傳送失敗", "找不到指定的區網裝置，請重新整理裝置清單。");
            return;
        };
        let link = self.link.clone();
        util::thread("localsend-tx", move || {
            let res = ls.send_files_to_peer(&peer, &[file]);
            link.send(Msg::ExtTransferSent(res));
        });
        self.say("跨裝置快傳", "正在傳送檔案…");
    }

    /// 釋放 `TransferManager` 外層鎖後再於背景執行緒透過 `Arc<LocalSendService>` 傳送文字，絕不凍結 UI 主執行緒。
    fn dispatch_localsend_text(&mut self, peer_id: String, text: String) {
        let handle = self.ext_rt.transfer.lock().ok().and_then(|t| t.localsend_handle());
        let Some(ls) = handle else {
            self.say("傳送失敗", "LocalSend 服務尚未啟動。");
            return;
        };
        let Some(peer) = ls.peers().into_iter().find(|p| p.fingerprint == peer_id) else {
            self.say("傳送失敗", "找不到指定的區網裝置，請重新整理裝置清單。");
            return;
        };
        let link = self.link.clone();
        util::thread("localsend-tx-text", move || {
            let res = ls.send_text_to_peer(&peer, &text);
            link.send(Msg::ExtTransferSent(res));
        });
        self.say("跨裝置快傳", "正在透過 LocalSend 傳送文字…");
    }

    fn build_transfer_config(&self) -> TransferConfig {
        let mut cfg = TransferConfig::default();
        if !self.ext_rt.settings.transfer_device_name.trim().is_empty() {
            cfg.device_name = self.ext_rt.settings.transfer_device_name.clone();
        }
        if let Some(dir) = &self.ext_rt.settings.transfer_save_dir {
            cfg.receive_dir = dir.clone();
        }
        cfg.convert_heic_to_jpg = self.ext_rt.settings.transfer_convert_heic_to_jpg;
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
                    self.clear_staged_transfer();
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
                // 若啟動失敗則不展開裝置面板，避免按鈕狀態錯亂顯示「收起裝置」
                if self.st.ext.transfer_running {
                    self.st.ext.transfer_peers_open ^= true;
                } else {
                    self.st.ext.transfer_peers_open = false;
                }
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
                self.spawn_ext_picker(true, ExtPickKind::ReceiveFolder);
            }
            ExtAct::SendFileToPeer(peer_id) => {
                self.spawn_ext_picker(false, ExtPickKind::SendFileToPeer(peer_id));
            }
            ExtAct::SendTextToPeer(peer_id) => {
                // 優先傳送「傳文字」輸入框內的文字；若輸入框為空則自動讀取剪貼簿文字直傳 LocalSend 裝置
                let draft = self.st.draft(Field::TransferText).trim().to_string();
                let payload = if !draft.is_empty() {
                    Some(draft)
                } else {
                    clipboard::read_text(self.link_host()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
                };
                if let Some(text) = payload {
                    self.st.drafts.insert(Field::TransferText, TextBox::default());
                    self.st.ext.transfer_text_open = false;
                    if self.st.field == Some(Field::TransferText) {
                        self.set_field(None);
                    }
                    self.dispatch_localsend_text(peer_id, text);
                    self.dirty |= topic::VIEW | topic::EDIT;
                } else {
                    self.st.ext.transfer_text_open = true;
                    self.st.drafts.insert(Field::TransferText, TextBox::default());
                    self.set_field(Some(Field::TransferText));
                    self.say("跨裝置快傳", "請先在輸入框輸入文字，或先複製文字到剪貼簿後再按「傳文字」");
                    self.dirty |= topic::VIEW;
                }
            }
            ExtAct::AcceptIncoming(sid) => {
                if let Ok(t) = self.ext_rt.transfer.lock() {
                    t.resolve_incoming_request(&sid, true);
                }
                self.st.ext.pending_incoming = None;
                // 接受後立刻於 120ms 內快速拉取收件事件，讓 LocalSend 文字幾乎瞬間寫入剪貼簿
                self.after(Tick::ExtPoll, 120);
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
                            let link_pos = self.link.clone();
                            let on_pos = Arc::new(move |x: i32, y: i32| {
                                link_pos.send(Msg::ExtTranslatePos(x, y));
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
                self.st.ext.translate_target_lang = lang.clone();
                if let Err(e) = self.ext_rt.translate.set_target_lang(&lang) {
                    self.say("即時字幕切換語言失敗", &e);
                }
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
                if self.st.ext.update_checking || self.st.ext.update_downloading {
                    return;
                }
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
                if self.st.ext.update_downloading {
                    return;
                }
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
            ExtAct::ToggleTransferTextBox => {
                self.st.ext.transfer_text_open ^= true;
                if self.st.ext.transfer_text_open {
                    self.st.drafts.insert(Field::TransferText, TextBox::default());
                    self.set_field(Some(Field::TransferText));
                    if !self.st.ext.transfer_peers.is_empty() {
                        self.st.ext.transfer_peers_open = true;
                    }
                } else if self.st.field == Some(Field::TransferText) {
                    self.set_field(None);
                }
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleTransferHeicToJpg => {
                let next = !self.ext_rt.settings.transfer_convert_heic_to_jpg;
                self.ext_rt.settings.transfer_convert_heic_to_jpg = next;
                self.ext_rt.save_settings();
                self.st.ext.transfer_convert_heic_to_jpg = next;
                let tcfg = self.build_transfer_config();
                if let Ok(mut t) = self.ext_rt.transfer.lock() {
                    t.update_config(tcfg);
                }
                self.dirty |= topic::VIEW;
            }
            ExtAct::ShareTransferFile => {
                self.spawn_ext_picker(false, ExtPickKind::ShareTransferFile);
            }
            ExtAct::ShareTransferPhoto => {
                self.spawn_ext_picker(false, ExtPickKind::ShareTransferPhoto);
            }
            ExtAct::ShareClipboardContent => {
                if !self.st.ext.transfer_running {
                    self.handle_ext_act(ExtAct::ToggleTransfer);
                }
                // 優先讀取剪貼簿圖片（如螢幕截圖）暫存為待傳送檔案並加入 Web Drop；若無圖片則讀取剪貼簿文字
                if let Ok(png_bytes) = veyntic_ext::transfer::read_clipboard_image_png() {
                    let seq = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0);
                    let temp_path = std::env::temp_dir().join(format!("veyntic_staged_clip_{}_{}.png", std::process::id(), seq));
                    if std::fs::write(&temp_path, &png_bytes).is_ok() {
                        if let Ok(t) = self.ext_rt.transfer.lock() {
                            let _ = t.share_photo_file(&temp_path, None);
                        }
                        self.clear_staged_transfer();
                        self.st.ext.staged_transfer = Some(StagedTransferUi::ClipboardImage {
                            temp_path: temp_path.to_string_lossy().into_owned(),
                            label: "剪貼簿截圖.png".into(),
                        });
                        self.st.ext.transfer_peers_open = true;
                        if !self.st.ext.transfer_peers.is_empty() {
                            self.st.ext.transfer_qr_open = false;
                        }
                        self.say("剪貼簿截圖已就緒", "請點選下方目標裝置傳送（手機掃碼亦可下載）");
                        self.dirty |= topic::VIEW;
                        return;
                    }
                }
                let clip_text = clipboard::read_text(self.link_host())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                if let Some(txt) = clip_text {
                    if let Ok(t) = self.ext_rt.transfer.lock() {
                        let _ = t.share_text(&txt, None);
                    }
                    self.clear_staged_transfer();
                    self.st.ext.staged_transfer = Some(StagedTransferUi::Text(txt));
                    self.st.ext.transfer_peers_open = true;
                    if !self.st.ext.transfer_peers.is_empty() {
                        self.st.ext.transfer_qr_open = false;
                    }
                    self.say("剪貼簿文字已就緒", "請點選下方目標裝置傳送（手機掃碼亦可複製）");
                    self.dirty |= topic::VIEW;
                } else {
                    self.say("跨裝置快傳", "剪貼簿目前沒有可分享的圖片或文字。");
                }
            }
            ExtAct::SendStagedToPeer(peer_id) => {
                let Some(staged) = self.st.ext.staged_transfer.clone() else {
                    self.say("跨裝置快傳", "請先選取要傳送的檔案、照片或輸入文字。");
                    return;
                };
                match staged {
                    StagedTransferUi::File { path, .. } => {
                        self.dispatch_localsend_file(peer_id, PathBuf::from(path));
                    }
                    StagedTransferUi::ClipboardImage { temp_path, .. } => {
                        self.dispatch_localsend_file(peer_id, PathBuf::from(temp_path));
                    }
                    StagedTransferUi::Text(text) => {
                        self.dispatch_localsend_text(peer_id, text);
                    }
                }
            }
            ExtAct::ClearStagedTransfer => {
                self.clear_staged_transfer();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleSuppressNativeToast => {
                let next = !self.st.ext.suppress_windows_toast_banners;
                self.ext_rt.settings.suppress_windows_toast_banners = next;
                self.ext_rt.save_settings();
                self.st.ext.suppress_windows_toast_banners = next;
                if let Ok(mut sup) = self.ext_rt.toast_suppressor.lock() {
                    sup.set_enabled(next);
                }
                self.say("通知設定", if next { "已隱藏 Windows 原生右下角通知橫幅" } else { "已恢復顯示 Windows 原生通知橫幅" });
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleMusicLyrics => {
                let next = !self.st.ext.music_lyrics_enabled;
                self.ext_rt.settings.music_lyrics_enabled = next;
                self.ext_rt.save_settings();
                self.st.ext.music_lyrics_enabled = next;
                if next {
                    self.ext_rt.lyrics.start();
                } else {
                    self.ext_rt.lyrics.stop();
                    self.st.ext.current_lyric_line.clear();
                }
                self.ensure_ext_poll();
                self.dirty |= topic::VIEW | topic::MEDIA;
            }
            ExtAct::ToggleAntigravityQuota => {
                let next = !self.st.ext.show_antigravity_quota;
                self.ext_rt.settings.show_antigravity_quota = next;
                self.ext_rt.save_settings();
                self.st.ext.show_antigravity_quota = next;
                crate::jobs::limits(&self.link, &self.st.cfg.ai, next);
                self.dirty |= topic::VIEW | topic::LIMITS;
            }
            ExtAct::CalibrateAntigravity(pct) => {
                if let Err(e) = ai_quota::set_quick_calibration(pct as f32, ai_quota::FIVE_HOUR_WINDOW_SECS) {
                    self.say("Antigravity 校準失敗", &e);
                } else {
                    self.st.ext.antigravity_used_pct = pct;
                    crate::jobs::limits(&self.link, &self.st.cfg.ai, self.st.ext.show_antigravity_quota);
                    self.say("Antigravity 額度", &format!("已更新為 {pct}%（5 小時視窗）"));
                }
                self.dirty |= topic::VIEW | topic::LIMITS;
            }
            ExtAct::OpenAntigravityQuotaFile => {
                let path = ai_quota::antigravity_quota_path();
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                    let _ = util::open(&parent.to_string_lossy());
                }
            }
        }
    }

    /// 依例外不覆蓋名單與工作列設定重新計算 `wins::FOLLOW`，清空規則後立刻停止多餘事件監聽。
    pub fn sync_non_overlay_follow(&mut self) {
        self.reserve();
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
                let trimmed = text.trim().to_string();
                self.ext_rt.settings.transfer_device_name = trimmed.clone();
                self.ext_rt.save_settings();
                self.st.ext.transfer_alias = if trimmed.is_empty() {
                    veyntic_ext::transfer::default_device_name()
                } else {
                    trimmed
                };
                self.st.drafts.insert(Field::TransferAlias, TextBox::new(&self.st.ext.transfer_alias));
                let tcfg = self.build_transfer_config();
                if let Ok(mut t) = self.ext_rt.transfer.lock() {
                    t.update_config(tcfg);
                }
                self.set_field(None);
                self.dirty |= topic::VIEW | topic::EDIT;
            }
            Field::TransferText => {
                if !text.is_empty() {
                    if !self.st.ext.transfer_running {
                        self.handle_ext_act(ExtAct::ToggleTransfer);
                    }
                    let res = self.ext_rt.transfer.lock().ok().map(|t| t.share_text(&text, None));
                    self.clear_staged_transfer();
                    self.st.ext.staged_transfer = Some(StagedTransferUi::Text(text));
                    self.st.ext.transfer_text_open = false;
                    self.st.ext.transfer_peers_open = true;
                    if !self.st.ext.transfer_peers.is_empty() {
                        self.st.ext.transfer_qr_open = false;
                    }
                    match res {
                        Some(Ok(_)) => self.say("文字已就緒", "請點選下方目標裝置傳送（手機掃碼亦可複製）"),
                        Some(Err(e)) => self.say("分享文字失敗", &e),
                        None => {}
                    }
                    self.st.drafts.insert(Field::TransferText, TextBox::default());
                    self.set_field(None);
                    self.dirty |= topic::VIEW | topic::EDIT;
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
