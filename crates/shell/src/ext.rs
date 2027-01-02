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
use std::path::{Path, PathBuf};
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

/// 透過系統原生 `IFileOpenDialog` 選擇檔案或資料夾（嚴格要求執行於 STA 執行緒）。
pub fn pick_path_dialog(folder: bool) -> Option<PathBuf> {
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // 若執行緒意外已處於 MTA（RPC_E_CHANGED_MODE），絕不強行於 MTA 呼叫 Shell Common Item Dialog
        if init == windows::Win32::Foundation::RPC_E_CHANGED_MODE {
            return None;
        }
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
        self.st.ext.command_palette_enabled = s.command_palette_enabled;
        self.st.ext.bar_wheel_volume_enabled = s.bar_wheel_volume_enabled;
        self.st.ext.hot_corners_enabled = s.hot_corners_enabled;
        self.st.ext.web_remote_enabled = s.web_remote_enabled;
        self.st.ext.explorer_context_menu_enabled = s.explorer_context_menu_enabled;
        self.st.ext.transfer_auto_action = match s.transfer_auto_action {
            veyntic_ext::config::TransferAutoAction::None => 0,
            veyntic_ext::config::TransferAutoAction::OpenFolder => 1,
            veyntic_ext::config::TransferAutoAction::CopyPath => 2,
        };
        self.st.ext.transfer_compress_clipboard_png = s.transfer_compress_clipboard_png;
        self.st.ext.clipboard_secret_guard_enabled = s.clipboard_secret_guard_enabled;
        self.st.ext.clipboard_secret_auto_clear = s.clipboard_secret_auto_clear;
        self.st.ext.clipboard_ignore_exes = s.clipboard_ignore_exes.clone();
        self.st.ext.translate_mic_mix_enabled = s.translate_mic_mix_enabled;
        self.st.ext.translate_font_size = s.translate_font_size;
        self.st.ext.translate_bg_opacity = s.translate_bg_opacity;
        self.st.ext.translate_show_original = s.translate_show_original;
        self.st.ext.meeting_join_capsule_enabled = s.meeting_join_capsule_enabled;
        self.st.ext.eye_care_enabled = s.eye_care_enabled;
        self.st.ext.eye_care_interval_mins = s.eye_care_interval_mins;
        self.st.ext.auto_profile_switch_enabled = s.auto_profile_switch_enabled;
        self.st.ext.profile_single_screen = s.profile_single_screen.clone();
        self.st.ext.profile_multi_screen = s.profile_multi_screen.clone();
        self.st.ext.clipboard_ai_assist_enabled = s.clipboard_ai_assist_enabled;
        self.st.ext.worklog_enabled = s.worklog_enabled;
        self.st.ext.meeting_pre_alert_enabled = s.meeting_pre_alert_enabled;
        self.st.ext.app_monitor_rules_enabled = s.app_monitor_rules_enabled;
        self.st.ext.mini_media_corner_enabled = s.mini_media_corner_enabled;
        self.st.ext.mic_indicator_enabled = s.mic_indicator_enabled;
        self.st.ext.headset_low_battery_alert_enabled = s.headset_low_battery_alert_enabled;
        self.st.ext.transfer_auto_classify_ext = s.transfer_auto_classify_ext;
        self.st.ext.transfer_sound_enabled = s.transfer_sound_enabled;
        self.st.ext.pinned_transfer_peers = s.pinned_transfer_peers.clone();
        self.st.ext.network_drop_alert_enabled = s.network_drop_alert_enabled;
        self.st.ext.auto_theme_schedule_enabled = s.auto_theme_schedule_enabled;
        self.st.ext.auto_theme_light_hour = s.auto_theme_light_hour;
        self.st.ext.auto_theme_dark_hour = s.auto_theme_dark_hour;
        self.st.ext.low_battery_saver_enabled = s.low_battery_saver_enabled;
        self.st.ext.custom_pill_badge_path = s.custom_pill_badge_path.as_ref().map(|p| p.to_string_lossy().to_string());
        self.st.ext.tw_holiday_capsule_enabled = s.tw_holiday_capsule_enabled;
        self.st.ext.power_change_toast_enabled = s.power_change_toast_enabled;
        if s.tw_holiday_capsule_enabled {
            let custom: Vec<smooth_core::tw_calendar::Anniversary> = s
                .tw_custom_anniversaries
                .iter()
                .map(|(n, m, d)| smooth_core::tw_calendar::Anniversary { name: n.clone(), month: *m, day: *d })
                .collect();
            self.st.ext.tw_holiday_label = smooth_core::tw_calendar::capsule_label(self.st.today(), &custom);
        }
        if s.mic_indicator_enabled {
            let _ = self.to.audio.send(smooth_platform::audio::Cmd::WatchMicrophones(true));
        }
        if let Some(ref badge_path) = s.custom_pill_badge_path {
            if let Ok(px) = smooth_platform::image::load(&badge_path.to_string_lossy(), 64) {
                self.st.icons.borrow_mut().insert(
                    "custom:pill_badge".into(),
                    Some(smooth_compose::Bitmap::new(px.w, px.h, px.bgra)),
                );
            }
        }
        self.st.ext.saved_profiles = veyntic_ext::profiles::list_profiles();
        self.st.ext.saved_layouts = veyntic_ext::window_layout::list_layout_snapshots().into_iter().map(|l| l.name).collect();
        self.st.ext.picker_color_format = match s.picker_color_format {
            veyntic_ext::config::ColorFormat::Hex => 0,
            veyntic_ext::config::ColorFormat::Rgb => 1,
            veyntic_ext::config::ColorFormat::Hsl => 2,
            veyntic_ext::config::ColorFormat::Oklch => 3,
        };
        smooth_platform::keys::PALETTE.store(s.command_palette_enabled, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut t) = self.ext_rt.transfer.lock() {
            t.set_remote_enabled(s.web_remote_enabled);
            t.set_preferred_ip(s.transfer_preferred_ip.clone());
        }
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

    /// 退出前安全關閉所有擴充背景服務、清理待傳暫存檔並強制還原 SmartPower。
    pub fn shutdown_ext(&mut self) {
        self.clear_staged_transfer();
        self.ext_rt.shutdown();
    }

    /// 按需排程下一次 `Tick::ExtPoll`；若無任何擴充背景服務運行，保持零輪詢、零耗能。
    fn ensure_ext_poll(&mut self) {
        let ext_active = self.ext_rt.any_service_active()
            || self.st.ext.hot_corners_enabled
            || self.st.ext.eye_care_enabled
            || self.st.ext.awake_active;
        if ext_active {
            self.after(Tick::ExtPoll, 1000);
        } else {
            self.cancel(Tick::ExtPoll);
        }
    }

    /// 每秒同步正在運行中的擴充背景服務狀態（快傳裝置／收檔請求、SmartPower tick、即時字幕狀態）。
    /// 僅在狀態實際變動時標記 `topic::VIEW`，避免待機或歌詞開關開啟時每秒全工作列空轉重繪。
    pub fn poll_ext(&mut self) {
        let mut changed = false;

        // 先同步即時字幕狀態與錯誤收尾：避免背景錯誤導致 any_service_active()==false 時提前 return 遺留殭屍視窗與錯誤訊息
        if self.ext_rt.translate.running || self.st.ext.translate_running {
            let snap = self.ext_rt.translate.snapshot();
            let active = self.ext_rt.translate.is_active();
            if self.st.ext.translate_running != active {
                self.st.ext.translate_running = active;
                changed = true;
            }
            if !active && self.ext_rt.translate.running {
                let err_msg = snap.last_error.clone();
                if let Some(ref err) = err_msg {
                    self.say("即時字幕", err);
                }
                self.ext_rt.translate.stop();
                changed = true;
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

        // 先檢查 Awake 定時到期（#36）
        if self.st.ext.awake_active {
            let expired = self.ext_rt.awake.lock().ok().map(|mut a| a.tick()).unwrap_or(false);
            if expired {
                self.st.ext.awake_active = false;
                self.st.ext.awake_remaining_label.clear();
                self.say("防休眠 Awake", "定時已到期，已恢復系統休眠設定");
                changed = true;
            }
        }
        // #44 20-20-20 護眼與久坐提醒（遊戲／全螢幕／勿擾自動順延 5 分鐘）
        {
            use std::sync::{Mutex, OnceLock};
            use std::time::{Duration, Instant};
            static EYE_CARE_NEXT: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
            let slot = EYE_CARE_NEXT.get_or_init(|| Mutex::new(None));
            if let Ok(mut next_at) = slot.lock() {
                if !self.st.ext.eye_care_enabled {
                    *next_at = None;
                } else {
                    let now = Instant::now();
                    let mins = self.st.ext.eye_care_interval_mins.max(5) as u64;
                    match *next_at {
                        None => *next_at = Some(now + Duration::from_secs(mins * 60)),
                        Some(due) if now >= due => {
                            if self.game || self.quiet() {
                                *next_at = Some(now + Duration::from_secs(5 * 60));
                            } else {
                                *next_at = Some(now + Duration::from_secs(mins * 60));
                                drop(next_at);
                                self.say("護眼 20-20-20", "請看 6 公尺外遠方 20 秒，起身放鬆肩頸！");
                                changed = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        // #6 螢幕四角熱區停留觸發（僅在開啟且非全螢幕遊戲時啟用）
        if self.st.ext.hot_corners_enabled && !self.game {
            use std::sync::{Mutex, OnceLock};
            use std::time::{Duration, Instant};
            use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
            static CORNER_STATE: OnceLock<Mutex<(Option<usize>, Option<Instant>, Option<Instant>)>> = OnceLock::new();
            let (cx, cy) = smooth_platform::util::cursor();
            let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
            let corner = if cx <= 4 && cy <= 4 {
                Some(0usize)
            } else if cx >= sw - 5 && cy <= 4 {
                Some(1)
            } else if cx <= 4 && cy >= sh - 5 {
                Some(2)
            } else if cx >= sw - 5 && cy >= sh - 5 {
                Some(3)
            } else {
                None
            };
            let mut fire: Option<veyntic_ext::config::HotCornerAction> = None;
            if let Ok(mut st) = CORNER_STATE.get_or_init(|| Mutex::new((None, None, None))).lock() {
                let now = Instant::now();
                if st.0 != corner {
                    st.0 = corner;
                    st.1 = corner.map(|_| now);
                } else if let (Some(idx), Some(entered)) = (corner, st.1) {
                    let cooled = st.2.map_or(true, |last| now.duration_since(last) >= Duration::from_millis(1200));
                    if cooled && now.duration_since(entered) >= Duration::from_millis(250) {
                        st.2 = Some(now);
                        st.1 = None;
                        fire = Some(self.ext_rt.settings.hot_corner_actions[idx]);
                    }
                }
            }
            if let Some(action) = fire {
                use veyntic_ext::config::HotCornerAction;
                match action {
                    HotCornerAction::None => {}
                    HotCornerAction::Palette => self.handle_ext_act(ExtAct::OpenPalette),
                    HotCornerAction::ShowDesktop => self.show_desktop(),
                    HotCornerAction::Clipboard => self.open(What::Clips, None, None),
                    HotCornerAction::Transfer => {
                        self.st.tab = Tab::Tools;
                        self.open(What::Home, None, None);
                    }
                    HotCornerAction::Ocr => self.handle_ext_act(ExtAct::ScreenOcrCapture),
                }
            }
        }
        // 同步字幕紀錄句數
        let t_cnt = self.ext_rt.translate.transcript_count();
        if self.st.ext.translate_transcript_count != t_cnt {
            self.st.ext.translate_transcript_count = t_cnt;
            changed = true;
        }
        if !self.ext_rt.any_service_active()
            && !self.st.ext.hot_corners_enabled
            && !self.st.ext.eye_care_enabled
            && !self.st.ext.awake_active
        {
            if changed {
                self.dirty |= topic::VIEW;
            }
            return;
        }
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
            let received_any = !new_web.is_empty() || !new_lan.is_empty();
            for ev in new_web {
                if let Some(txt) = ev.text_content {
                    if let Ok(mut t) = self.ext_rt.transfer.lock() {
                        t.record_history("接收", "文字", &ev.summary, &txt);
                    }
                    self.copy_received_text(txt);
                    self.say_bg("收到快傳文字（已自動複製）", &format!("來自 {}：{}", ev.sender, ev.summary));
                } else {
                    let target = ev.saved_path.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                    if let Ok(mut t) = self.ext_rt.transfer.lock() {
                        t.record_history("接收", "檔案", &ev.summary, &target);
                    }
                    match self.ext_rt.settings.transfer_auto_action {
                        veyntic_ext::config::TransferAutoAction::OpenFolder => {
                            let _ = util::open(&self.st.ext.transfer_receive_dir);
                        }
                        veyntic_ext::config::TransferAutoAction::CopyPath => {
                            if !target.is_empty() {
                                self.copy(&target);
                            }
                        }
                        veyntic_ext::config::TransferAutoAction::None => {}
                    }
                    self.say_bg("收到快傳檔案", &format!("來自 {}：{}", ev.sender, ev.summary));
                }
                changed = true;
            }
            for item in new_lan {
                if let Some(txt) = item.text_content {
                    if let Ok(mut t) = self.ext_rt.transfer.lock() {
                        t.record_history("接收", "文字", &item.summary, &txt);
                    }
                    self.copy_received_text(txt);
                    self.say_bg("收到 LocalSend 文字（已自動複製）", &format!("來自 {}：{}", item.sender, item.summary));
                } else {
                    let target = item.saved_path.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                    if let Ok(mut t) = self.ext_rt.transfer.lock() {
                        t.record_history("接收", "檔案", &item.summary, &target);
                    }
                    match self.ext_rt.settings.transfer_auto_action {
                        veyntic_ext::config::TransferAutoAction::OpenFolder => {
                            let _ = util::open(&self.st.ext.transfer_receive_dir);
                        }
                        veyntic_ext::config::TransferAutoAction::CopyPath => {
                            if !target.is_empty() {
                                self.copy(&target);
                            }
                        }
                        veyntic_ext::config::TransferAutoAction::None => {}
                    }
                    self.say_bg("收到 LocalSend 檔案", &format!("來自 {}：{}", item.sender, item.summary));
                }
                changed = true;
            }
            if received_any && self.ext_rt.settings.transfer_sound_enabled {
                smooth_platform::audio::chime();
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
        let mut next_peers: Vec<TransferPeerUi> = snap
            .peers
            .into_iter()
            .map(|p| {
                let alias = self
                    .ext_rt
                    .settings
                    .transfer_peer_aliases
                    .get(&p.fingerprint)
                    .filter(|a| !a.trim().is_empty())
                    .cloned()
                    .unwrap_or(p.alias);
                TransferPeerUi { id: p.fingerprint, alias, ip: p.ip, port: p.port }
            })
            .collect();
        // #33 常用釘選裝置固定置頂
        let pinned = &self.ext_rt.settings.pinned_transfer_peers;
        next_peers.sort_by_key(|p| !pinned.iter().any(|x| x == &p.id));
        self.st.ext.transfer_available_ips = snap.available_ips;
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
            for s in &mut self.screens {
                s.make_way_rule(0);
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
                    self.screens[idx].make_way_rule(0);
                }
                RetreatAction::BehindWindow { target_hwnd } => {
                    let _ = tray_busy;
                    self.screens[idx].make_way_rule(target_hwnd);
                }
                RetreatAction::None => {
                    self.screens[idx].make_way_rule(0);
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
            Ok(msg) => {
                if self.ext_rt.settings.transfer_sound_enabled {
                    smooth_platform::audio::chime();
                }
                self.say("跨裝置快傳", &msg);
            }
            Err(err) => self.say("傳送失敗", &err),
        }
        self.dirty |= topic::VIEW;
    }

    /// 同步即時字幕懸浮條拖曳後的新座標回主執行緒記憶體設定並落盤，避免後續存檔覆寫遺失。
    pub fn on_ext_translate_pos(&mut self, x: i32, y: i32) {
        self.ext_rt.settings.translate_overlay_pos = Some((x, y));
        self.ext_rt.save_settings();
    }

    /// 於純 STA 背景執行緒開啟原生選檔／選資料夾對話框，避免 `util::thread` 的 MTA 初始化衝突。
    fn spawn_ext_picker(&mut self, folder: bool, kind: ExtPickKind) {
        self.close(false);
        let link = self.link.clone();
        let _ = std::thread::Builder::new()
            .name("ext-file-picker".to_string())
            .spawn(move || {
                let picked = pick_path_dialog(folder);
                link.send(Msg::ExtPathPicked(kind, picked));
            });
    }

    /// 清除目前「待傳送」暫存內容，並同步撤銷 Web Drop 清單上的對應項目（避免殘留 404 破圖）。
    fn clear_staged_transfer(&mut self) {
        let Some(prev) = self.st.ext.staged_transfer.take() else {
            return;
        };
        let share_id = match &prev {
            StagedTransferUi::File { web_share_id, .. }
            | StagedTransferUi::Text { web_share_id, .. }
            | StagedTransferUi::ClipboardImage { web_share_id, .. } => web_share_id.clone(),
        };
        if let Some(id) = share_id {
            if let Ok(t) = self.ext_rt.transfer.lock() {
                t.remove_web_share_item(&id);
            }
        }
    }

    /// 處理背景剪貼簿截圖（壓縮 PNG）讀取結果。
    pub fn on_ext_clipboard_prepared(&mut self, res: Result<(Vec<u8>, Option<PathBuf>), String>) {
        match res {
            Ok((png_bytes, Some(temp_path))) => {
                if !self.st.ext.transfer_running {
                    let _ = std::fs::remove_file(&temp_path);
                    return;
                }
                let share_id = self
                    .ext_rt
                    .transfer
                    .lock()
                    .ok()
                    .and_then(|t| t.add_web_share_image_bytes(png_bytes, "剪貼簿截圖").ok())
                    .map(|item| item.id);
                self.clear_staged_transfer();
                self.st.ext.staged_transfer = Some(StagedTransferUi::ClipboardImage {
                    temp_file: TempFileGuard::new(temp_path),
                    label: "剪貼簿截圖.png".into(),
                    web_share_id: share_id,
                });
                self.st.ext.transfer_peers_open = true;
                if !self.st.ext.transfer_peers.is_empty() {
                    self.st.ext.transfer_qr_open = false;
                }
                self.say("剪貼簿截圖已就緒", "請點選下方目標裝置傳送（手機掃碼亦可下載）");
                self.dirty |= topic::VIEW;
            }
            Ok((_, None)) | Err(_) => {
                let clip_text = clipboard::read_text(self.link_host())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                if let Some(txt) = clip_text {
                    let share_res = self.ext_rt.transfer.lock().ok().map(|t| t.add_web_share_text(&txt));
                    match share_res {
                        Some(Ok(item)) => {
                            self.clear_staged_transfer();
                            self.st.ext.staged_transfer = Some(StagedTransferUi::Text {
                                text: txt,
                                web_share_id: Some(item.id),
                            });
                            self.st.ext.transfer_peers_open = true;
                            if !self.st.ext.transfer_peers.is_empty() {
                                self.st.ext.transfer_qr_open = false;
                            }
                            self.say("剪貼簿文字已就緒", "請點選下方目標裝置傳送（手機掃碼亦可複製）");
                        }
                        Some(Err(e)) => self.say("分享剪貼簿失敗", &e),
                        None => self.say("分享剪貼簿失敗", "無法存取快傳服務狀態。"),
                    }
                    self.dirty |= topic::VIEW;
                } else {
                    self.say("跨裝置快傳", "剪貼簿目前沒有可分享的圖片或文字。");
                }
            }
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
                self.dispatch_localsend_file(peer_id, path, None);
            }
            ExtPickKind::ShelfAdd => {
                let s = path.to_string_lossy().into_owned();
                if !self.st.ext.shelf_files.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                    self.st.ext.shelf_files.push(s);
                    self.say("檔案暫存架", "已加入暫存檔案");
                    self.dirty |= topic::VIEW;
                }
            }
            ExtPickKind::ShareTransferFile | ExtPickKind::ShareTransferPhoto => {
                let is_photo = matches!(kind, ExtPickKind::ShareTransferPhoto);
                if !self.st.ext.transfer_running {
                    self.handle_ext_act(ExtAct::ToggleTransfer);
                }
                if !self.st.ext.transfer_running {
                    return;
                }
                let res = self.ext_rt.transfer.lock().ok().map(|t| {
                    if is_photo {
                        t.add_web_share_photo_file(&path)
                    } else {
                        t.add_web_share_file(&path)
                    }
                });
                let label = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string_lossy().into_owned());
                match res {
                    Some(Ok(item)) => {
                        self.clear_staged_transfer();
                        self.st.ext.staged_transfer = Some(StagedTransferUi::File {
                            path: path.to_string_lossy().into_owned(),
                            label: label.clone(),
                            is_photo,
                            web_share_id: Some(item.id),
                        });
                        self.st.ext.transfer_peers_open = true;
                        // 若區網已有在線裝置，自動收起 QR 讓目標裝置清單一眼可見
                        if !self.st.ext.transfer_peers.is_empty() {
                            self.st.ext.transfer_qr_open = false;
                        }
                        self.say("已選好待傳送項目", &format!("「{label}」已就緒，請點選下方裝置傳送"));
                    }
                    Some(Err(e)) => self.say("跨裝置快傳", &e),
                    None => self.say("跨裝置快傳", "無法存取快傳服務狀態。"),
                }
                // 選完檔案後自動帶回主面板「工具」分頁，方便直接點選目標手機傳送
                self.st.tab = Tab::Tools;
                self.open(What::Home, None, None);
                self.dirty |= topic::VIEW;
            }
        }
    }

    /// 釋放 `TransferManager` 外層鎖後再於背景執行緒透過 `Arc<LocalSendService>` 傳檔，絕不凍結 UI 主執行緒。
    fn dispatch_localsend_file(&mut self, peer_id: String, file: PathBuf, keep_alive: Option<TempFileGuard>) {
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
            let _keep = keep_alive;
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
        cfg.auto_classify_by_ext = self.ext_rt.settings.transfer_auto_classify_ext;
        cfg
    }

    /// 依單／多螢幕拓撲自動切換工作列情境配置檔（由 `app.rs::rebuild()` 呼叫，防重入）。
    pub fn maybe_auto_switch_profile(&mut self) {
        if !self.ext_rt.settings.auto_profile_switch_enabled {
            return;
        }
        let target = if self.screens.len() > 1 {
            self.ext_rt.settings.profile_multi_screen.trim().to_string()
        } else {
            self.ext_rt.settings.profile_single_screen.trim().to_string()
        };
        if target.is_empty() || target == self.st.ext.active_profile_name {
            return;
        }
        if let Ok(toml_text) = veyntic_ext::profiles::load_profile(&target) {
            if let Some(cfg) = smooth_core::config::Config::given(&toml_text) {
                self.st.ext.active_profile_name = target.clone();
                self.st.cfg = cfg;
                self.st.cfg.repair();
                self.save();
                self.restyle();
                self.say("自動切換配置檔", &format!("已套用「{target}」"));
            }
        }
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
                                font_size: self.ext_rt.settings.translate_font_size,
                                bg_opacity: self.ext_rt.settings.translate_bg_opacity,
                                show_original: self.ext_rt.settings.translate_show_original,
                                mic_mix_enabled: self.ext_rt.settings.translate_mic_mix_enabled,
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
                if self.st.ext.update_downloading {
                    return;
                }
                self.st.ext.update_downloading = true;
                self.st.ext.update_status = "正在準備切回 v2 原架構穩定版…".into();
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
                self.dirty |= topic::VIEW | topic::UPDATE;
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
                // #19 優先偵測剪貼簿檔案（CF_HDROP），其次圖片，最後純文字
                if let Some(files) = veyntic_ext::transfer::read_clipboard_file_paths() {
                    if let Some(first) = files.into_iter().next() {
                        self.on_ext_path_picked(ExtPickKind::ShareTransferFile, Some(first));
                        return;
                    }
                }
                if !self.st.ext.transfer_running {
                    self.handle_ext_act(ExtAct::ToggleTransfer);
                }
                if !self.st.ext.transfer_running {
                    return;
                }
                // 於背景執行緒讀取與編碼剪貼簿圖片，避免高解析度截圖凍結工作列 UI 主執行緒
                let link = self.link.clone();
                util::thread("ext-clip-prep", move || {
                    static CLIP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                    match veyntic_ext::transfer::read_clipboard_image_png() {
                        Ok(png_bytes) => {
                            let seq = CLIP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let ts = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_millis())
                                .unwrap_or(0);
                            let temp_path = std::env::temp_dir().join(format!(
                                "veyntic_staged_clip_{}_{}_{}.png",
                                std::process::id(),
                                ts,
                                seq
                            ));
                            if std::fs::write(&temp_path, &png_bytes).is_ok() {
                                link.send(Msg::ExtClipboardPrepared(Ok((png_bytes, Some(temp_path)))));
                            } else {
                                link.send(Msg::ExtClipboardPrepared(Err("寫入剪貼簿暫存檔失敗".into())));
                            }
                        }
                        Err(e) => link.send(Msg::ExtClipboardPrepared(Err(e))),
                    }
                });
                self.dirty |= topic::VIEW;
            }
            ExtAct::SendStagedToPeer(peer_id) => {
                let Some(staged) = self.st.ext.staged_transfer.clone() else {
                    self.say("跨裝置快傳", "請先選取要傳送的檔案、照片或輸入文字。");
                    return;
                };
                match staged {
                    StagedTransferUi::File { path, .. } => {
                        self.dispatch_localsend_file(peer_id, PathBuf::from(path), None);
                    }
                    StagedTransferUi::ClipboardImage { temp_file, .. } => {
                        let p = temp_file.0.path.clone();
                        self.dispatch_localsend_file(peer_id, p, Some(temp_file));
                    }
                    StagedTransferUi::Text { text, .. } => {
                        self.dispatch_localsend_text(peer_id, text);
                    }
                }
            }
            ExtAct::ClearStagedTransfer => {
                self.clear_staged_transfer();
                self.dirty |= topic::VIEW;
            }
            ExtAct::NextTransferPeersPage => {
                let pages = (self.st.ext.transfer_peers.len() + 3) / 4;
                if pages > 1 {
                    self.st.ext.transfer_peers_page = (self.st.ext.transfer_peers_page + 1) % pages;
                    self.dirty |= topic::VIEW;
                }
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
            // === 29 項新功能擴充動作處理 ===
            ExtAct::OpenPalette => {
                self.open(What::Palette, None, None);
            }
            ExtAct::TogglePaletteEnabled => {
                self.ext_rt.settings.command_palette_enabled = !self.ext_rt.settings.command_palette_enabled;
                self.st.ext.command_palette_enabled = self.ext_rt.settings.command_palette_enabled;
                smooth_platform::keys::PALETTE.store(self.st.ext.command_palette_enabled, std::sync::atomic::Ordering::Relaxed);
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleBarWheelVolume => {
                self.ext_rt.settings.bar_wheel_volume_enabled = !self.ext_rt.settings.bar_wheel_volume_enabled;
                self.st.ext.bar_wheel_volume_enabled = self.ext_rt.settings.bar_wheel_volume_enabled;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleHotCorners => {
                self.ext_rt.settings.hot_corners_enabled = !self.ext_rt.settings.hot_corners_enabled;
                self.st.ext.hot_corners_enabled = self.ext_rt.settings.hot_corners_enabled;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleWebRemote => {
                self.ext_rt.settings.web_remote_enabled = !self.ext_rt.settings.web_remote_enabled;
                self.st.ext.web_remote_enabled = self.ext_rt.settings.web_remote_enabled;
                if let Ok(mut t) = self.ext_rt.transfer.lock() {
                    t.set_remote_enabled(self.st.ext.web_remote_enabled);
                }
                self.ext_rt.save_settings();
                self.say("手機遠端遙控", if self.st.ext.web_remote_enabled { "已開啟（重新整理手機網頁即顯示遙控分頁）" } else { "已關閉" });
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleExplorerContextMenu => {
                let next = !self.ext_rt.settings.explorer_context_menu_enabled;
                let exe = std::env::current_exe().unwrap_or_default();
                match veyntic_ext::context_menu::set_explorer_context_menu(next, &exe) {
                    Ok(()) => {
                        self.ext_rt.settings.explorer_context_menu_enabled = next;
                        self.st.ext.explorer_context_menu_enabled = next;
                        self.ext_rt.save_settings();
                        self.say("檔案總管右鍵選單", if next { "已註冊（HKCU 免管理員）" } else { "已移除" });
                    }
                    Err(e) => self.say("右鍵選單設定失敗", &e),
                }
                self.dirty |= topic::VIEW;
            }
            ExtAct::CycleTransferIp => {
                let picked = self.ext_rt.transfer.lock().ok().and_then(|mut t| {
                    let info = t.cycle_webdrop_ip()?;
                    let snap = t.snapshot();
                    Some((info, snap))
                });
                if let Some(((ip, lbl), snap)) = picked {
                    self.ext_rt.settings.transfer_preferred_ip = Some(ip.clone());
                    self.ext_rt.save_settings();
                    self.apply_transfer_snapshot(snap);
                    self.say("切換網卡", &format!("已切換至 {ip}（{lbl}）"));
                }
                self.dirty |= topic::VIEW;
            }
            ExtAct::CycleTransferAutoAction => {
                use veyntic_ext::config::TransferAutoAction;
                let next = match self.ext_rt.settings.transfer_auto_action {
                    TransferAutoAction::None => (TransferAutoAction::OpenFolder, 1u8, "自動開啟收檔夾"),
                    TransferAutoAction::OpenFolder => (TransferAutoAction::CopyPath, 2u8, "自動複製檔案路徑"),
                    TransferAutoAction::CopyPath => (TransferAutoAction::None, 0u8, "無自動動作"),
                };
                self.ext_rt.settings.transfer_auto_action = next.0;
                self.st.ext.transfer_auto_action = next.1;
                self.ext_rt.save_settings();
                self.say("收檔後自動動作", next.2);
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleCompressClipboardPng => {
                self.ext_rt.settings.transfer_compress_clipboard_png = !self.ext_rt.settings.transfer_compress_clipboard_png;
                self.st.ext.transfer_compress_clipboard_png = self.ext_rt.settings.transfer_compress_clipboard_png;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ClearTransferHistory => {
                if let Ok(mut t) = self.ext_rt.transfer.lock() {
                    t.clear_history();
                }
                self.st.ext.transfer_history.clear();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleClipSecretGuard => {
                self.ext_rt.settings.clipboard_secret_guard_enabled = !self.ext_rt.settings.clipboard_secret_guard_enabled;
                self.st.ext.clipboard_secret_guard_enabled = self.ext_rt.settings.clipboard_secret_guard_enabled;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleClipSecretAutoClear => {
                self.ext_rt.settings.clipboard_secret_auto_clear = !self.ext_rt.settings.clipboard_secret_auto_clear;
                self.st.ext.clipboard_secret_auto_clear = self.ext_rt.settings.clipboard_secret_auto_clear;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::RemoveClipIgnoreExe(exe) => {
                self.ext_rt.settings.clipboard_ignore_exes.retain(|x| !x.eq_ignore_ascii_case(&exe));
                self.st.ext.clipboard_ignore_exes = self.ext_rt.settings.clipboard_ignore_exes.clone();
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleTranslateMicMix => {
                self.ext_rt.settings.translate_mic_mix_enabled = !self.ext_rt.settings.translate_mic_mix_enabled;
                self.st.ext.translate_mic_mix_enabled = self.ext_rt.settings.translate_mic_mix_enabled;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::StepTranslateFontSize(delta) => {
                let next = (self.ext_rt.settings.translate_font_size as i32 + delta).clamp(16, 36) as u16;
                self.ext_rt.settings.translate_font_size = next;
                self.st.ext.translate_font_size = next;
                self.ext_rt.save_settings();
                self.ext_rt.translate.update_overlay_style(
                    self.ext_rt.settings.translate_font_size,
                    self.ext_rt.settings.translate_bg_opacity,
                    self.ext_rt.settings.translate_show_original,
                );
                self.dirty |= topic::VIEW;
            }
            ExtAct::StepTranslateOpacity(delta) => {
                let next = (self.ext_rt.settings.translate_bg_opacity as i32 + delta).clamp(80, 245) as u8;
                self.ext_rt.settings.translate_bg_opacity = next;
                self.st.ext.translate_bg_opacity = next;
                self.ext_rt.save_settings();
                self.ext_rt.translate.update_overlay_style(
                    self.ext_rt.settings.translate_font_size,
                    self.ext_rt.settings.translate_bg_opacity,
                    self.ext_rt.settings.translate_show_original,
                );
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleTranslateShowOriginal => {
                self.ext_rt.settings.translate_show_original = !self.ext_rt.settings.translate_show_original;
                self.st.ext.translate_show_original = self.ext_rt.settings.translate_show_original;
                self.ext_rt.save_settings();
                self.ext_rt.translate.update_overlay_style(
                    self.ext_rt.settings.translate_font_size,
                    self.ext_rt.settings.translate_bg_opacity,
                    self.ext_rt.settings.translate_show_original,
                );
                self.dirty |= topic::VIEW;
            }
            ExtAct::ExportTranscript(as_srt) => {
                let dir = self.ext_rt.settings.transfer_save_dir.clone().unwrap_or_else(|| {
                    std::env::var_os("USERPROFILE")
                        .map(|p| PathBuf::from(p).join("Documents"))
                        .unwrap_or_else(std::env::temp_dir)
                });
                match self.ext_rt.translate.export_transcript(&dir, as_srt) {
                    Ok(p) => self.say("已匯出逐字稿", &p.to_string_lossy()),
                    Err(e) => self.say("匯出逐字稿失敗", &e),
                }
            }
            ExtAct::ToggleMeetingJoinCapsule => {
                self.ext_rt.settings.meeting_join_capsule_enabled = !self.ext_rt.settings.meeting_join_capsule_enabled;
                self.st.ext.meeting_join_capsule_enabled = self.ext_rt.settings.meeting_join_capsule_enabled;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleEyeCare => {
                self.ext_rt.settings.eye_care_enabled = !self.ext_rt.settings.eye_care_enabled;
                self.st.ext.eye_care_enabled = self.ext_rt.settings.eye_care_enabled;
                self.ext_rt.save_settings();
                self.say("20-20-20 護眼提醒", if self.st.ext.eye_care_enabled { "已啟用" } else { "已關閉" });
                self.dirty |= topic::VIEW;
            }
            ExtAct::StepEyeCareInterval(delta) => {
                let next = (self.ext_rt.settings.eye_care_interval_mins as i32 + delta).clamp(5, 120) as u32;
                self.ext_rt.settings.eye_care_interval_mins = next;
                self.st.ext.eye_care_interval_mins = next;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleAutoProfileSwitch => {
                self.ext_rt.settings.auto_profile_switch_enabled = !self.ext_rt.settings.auto_profile_switch_enabled;
                self.st.ext.auto_profile_switch_enabled = self.ext_rt.settings.auto_profile_switch_enabled;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::SaveProfileNow => {
                self.submit_ext_field(Field::ProfileName);
            }
            ExtAct::LoadProfile(name) => {
                match veyntic_ext::profiles::load_profile(&name) {
                    Ok(toml_text) => {
                        if let Some(cfg) = smooth_core::config::Config::given(&toml_text) {
                            self.st.cfg = cfg;
                            self.dirty |= topic::ALL;
                            self.say("工作列配置檔", &format!("已套用：{name}"));
                        } else {
                            self.say("工作列配置檔", "配置檔內容解析失敗");
                        }
                    }
                    Err(e) => self.say("載入配置檔失敗", &e),
                }
            }
            ExtAct::DeleteProfile(name) => {
                let _ = veyntic_ext::profiles::delete_profile(&name);
                self.st.ext.saved_profiles = veyntic_ext::profiles::list_profiles();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleAwake(mins) => {
                let outcome = self.ext_rt.awake.lock().ok().map(|mut a| {
                    if a.is_active() && mins.is_none() {
                        a.disable();
                        (false, String::new())
                    } else {
                        let dur = mins.map(|m| std::time::Duration::from_secs(m * 60));
                        a.enable(dur);
                        let lbl = mins.map(|m| format!("{m} 分")).unwrap_or_else(|| "持續".into());
                        (true, lbl)
                    }
                });
                if let Some((active, lbl)) = outcome {
                    self.st.ext.awake_active = active;
                    self.st.ext.awake_remaining_label = lbl.clone();
                    if active {
                        self.say("防休眠 Awake", &format!("已啟用（{lbl}）"));
                    } else {
                        self.say("防休眠 Awake", "已關閉，恢復系統休眠設定");
                    }
                }
                self.dirty |= topic::VIEW;
            }
            ExtAct::SnapFrontWindow(zone_id) => {
                use veyntic_ext::window_layout::{snap_window, SnapZone};
                let zone = match zone_id {
                    0 => SnapZone::LeftHalf,
                    1 => SnapZone::RightHalf,
                    2 => SnapZone::TopLeft,
                    3 => SnapZone::TopRight,
                    4 => SnapZone::BottomLeft,
                    5 => SnapZone::BottomRight,
                    6 => SnapZone::LeftThird,
                    7 => SnapZone::CenterThird,
                    8 => SnapZone::RightThird,
                    9 => SnapZone::Center75,
                    10 => SnapZone::WideLeft25,
                    11 => SnapZone::WideCenter50,
                    12 => SnapZone::WideRight25,
                    13 => SnapZone::WideLeft40,
                    14 => SnapZone::WideRight60,
                    15 => SnapZone::LeftTwoThirds,
                    16 => SnapZone::RightTwoThirds,
                    _ => SnapZone::Maximize,
                };
                match snap_window(self.st.active, zone) {
                    Ok(msg) => self.say("視窗分屏", &msg),
                    Err(e) => self.say("視窗分屏", &e),
                }
            }
            ExtAct::ToggleFrontTopmost => {
                match veyntic_ext::window_layout::toggle_topmost(self.st.active) {
                    Ok(on) => self.say("視窗置頂", if on { "已設為永遠置頂" } else { "已取消置頂" }),
                    Err(e) => self.say("視窗置頂", &e),
                }
            }
            ExtAct::CycleFrontOpacity => {
                match veyntic_ext::window_layout::cycle_opacity(self.st.active, None) {
                    Ok(a) => self.say("視窗透明度", &format!("{}%", (a as f32 / 255.0 * 100.0).round() as u32)),
                    Err(e) => self.say("視窗透明度", &e),
                }
            }
            ExtAct::ThrowFrontMonitor(delta) => {
                match veyntic_ext::window_layout::throw_window_to_monitor(self.st.active, delta) {
                    Ok(msg) => self.say("跨螢幕甩窗", &msg),
                    Err(e) => self.say("跨螢幕甩窗", &e),
                }
            }
            ExtAct::UndoSnap => {
                match veyntic_ext::window_layout::undo_last_snap() {
                    Ok(msg) => self.say("視窗還原", &msg),
                    Err(e) => self.say("視窗還原", &e),
                }
            }
            ExtAct::CaptureLayout => {
                match veyntic_ext::window_layout::capture_layout_snapshot("預設工作區") {
                    Ok(n) => {
                        self.st.ext.saved_layouts = veyntic_ext::window_layout::list_layout_snapshots().into_iter().map(|s| s.name).collect();
                        self.say("工作區快照", &format!("已儲存 {n} 個視窗位置"));
                    }
                    Err(e) => self.say("工作區快照失敗", &e),
                }
                self.dirty |= topic::VIEW;
            }
            ExtAct::RestoreLayout(name) => {
                match veyntic_ext::window_layout::restore_layout_snapshot(&name) {
                    Ok(n) => self.say("工作區快照", &format!("已還原 {n} 個視窗")),
                    Err(e) => self.say("還原佈局失敗", &e),
                }
            }
            ExtAct::ScreenPinCapture => {
                self.say("截圖釘選", "請左鍵拖曳框選欲釘選區域（Esc 取消）");
                veyntic_ext::region_capture::capture_region_async(|res| {
                    if let Some(r) = res {
                        let _ = veyntic_ext::screen_pin::pin_bgra(r.x, r.y, r.w, r.h, r.bgra);
                    }
                });
            }
            ExtAct::ScreenOcrCapture => {
                self.say("離線螢幕 OCR", "請左鍵拖曳框選欲辨識文字的區域（Esc 取消）");
                let link = self.link.clone();
                veyntic_ext::region_capture::capture_region_async(move |res| {
                    if let Some(r) = res {
                        match veyntic_ext::ocr::recognize_bgra(r.w as u32, r.h as u32, &r.bgra) {
                            Ok(text) if !text.trim().is_empty() => {
                                let _ = smooth_platform::clipboard::write(0, &smooth_platform::clipboard::Clip::Text(text.clone()));
                                link.send(Msg::ExtTransferSent(Ok(format!("OCR 已複製：{}", text.chars().take(48).collect::<String>()))));
                            }
                            Ok(_) => link.send(Msg::ExtTransferSent(Err("選區未辨識到文字".into()))),
                            Err(e) => link.send(Msg::ExtTransferSent(Err(format!("OCR 失敗：{e}")))),
                        }
                    }
                });
            }
            ExtAct::OpenPixelRuler => {
                self.say("像素尺", "請左鍵拖曳量測區域（Esc 取消）");
                let link = self.link.clone();
                crate::pick::ruler(move |res| {
                    if let Some((w, h, diag)) = res {
                        let s = format!("{w} × {h} px (對角 {diag:.1} px)");
                        let _ = smooth_platform::clipboard::write(0, &smooth_platform::clipboard::Clip::Text(s.clone()));
                        link.send(Msg::ExtTransferSent(Ok(format!("已複製量測：{s}"))));
                    }
                });
            }
            ExtAct::CycleColorFormat => {
                use veyntic_ext::config::ColorFormat;
                let next = match self.ext_rt.settings.picker_color_format {
                    ColorFormat::Hex => (ColorFormat::Rgb, 1u8, "RGB"),
                    ColorFormat::Rgb => (ColorFormat::Hsl, 2u8, "HSL"),
                    ColorFormat::Hsl => (ColorFormat::Oklch, 3u8, "OKLCH"),
                    ColorFormat::Oklch => (ColorFormat::Hex, 0u8, "HEX"),
                };
                self.ext_rt.settings.picker_color_format = next.0;
                self.st.ext.picker_color_format = next.1;
                self.ext_rt.save_settings();
                self.say("取色器格式", &format!("已切換為 {}", next.2));
                self.dirty |= topic::VIEW;
            }
            ExtAct::NewStickyNote => {
                match veyntic_ext::sticky_notes::open_note_window(None) {
                    Ok(id) => self.say("桌面便利貼", &format!("已開啟便利貼 #{id}")),
                    Err(e) => self.say("便利貼開啟失敗", &e),
                }
            }
            ExtAct::QuickImageCleanJpg => {
                let link = self.link.clone();
                let _ = std::thread::Builder::new().name("veyntic-img-jpg".into()).spawn(move || {
                    if let Some(src) = pick_path_dialog(false) {
                        let dst = src.with_extension("clean.jpg");
                        match veyntic_ext::transfer::image_tools::process_image_wic(
                            &src,
                            &dst,
                            veyntic_ext::transfer::image_tools::OutputImageFormat::JpgClean,
                            None,
                        ) {
                            Ok(p) => link.send(Msg::ExtTransferSent(Ok(format!("已去 EXIF 輸出：{}", p.display())))),
                            Err(e) => link.send(Msg::ExtTransferSent(Err(format!("圖片處理失敗：{e}")))),
                        }
                    }
                });
            }
            ExtAct::QuickImageMergePdf => {
                let inputs: Vec<PathBuf> = self.st.ext.shelf_files.iter().map(PathBuf::from).collect();
                if inputs.is_empty() {
                    self.say("多圖轉 PDF", "請先將圖片加入下方「檔案暫存架」");
                    return;
                }
                let out_dir = self.ext_rt.settings.transfer_save_dir.clone().unwrap_or_else(|| {
                    std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Documents")).unwrap_or_else(std::env::temp_dir)
                });
                let link = self.link.clone();
                let _ = std::thread::Builder::new().name("veyntic-img-pdf".into()).spawn(move || {
                    let out_pdf = out_dir.join(format!("Veyntic-Images-{}.pdf", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)));
                    match veyntic_ext::transfer::image_tools::merge_images_to_pdf(&inputs, &out_pdf) {
                        Ok(p) => link.send(Msg::ExtTransferSent(Ok(format!("已合併 PDF：{}", p.display())))),
                        Err(e) => link.send(Msg::ExtTransferSent(Err(format!("PDF 合併失敗：{e}")))),
                    }
                });
            }
            ExtAct::ShelfAddPick => {
                let link = self.link.clone();
                let _ = std::thread::Builder::new().name("veyntic-shelf-pick".into()).spawn(move || {
                    if let Some(p) = pick_path_dialog(false) {
                        link.send(Msg::ExtPathPicked(ExtPickKind::ShelfAdd, Some(p)));
                    }
                });
            }
            ExtAct::ShelfRemove(idx) => {
                if idx < self.st.ext.shelf_files.len() {
                    self.st.ext.shelf_files.remove(idx);
                    self.dirty |= topic::VIEW;
                }
            }
            ExtAct::ShelfClear => {
                self.st.ext.shelf_files.clear();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ShelfDragOut => {
                if !self.st.ext.shelf_files.is_empty() {
                    let files = self.st.ext.shelf_files.clone();
                    let _ = crate::take::start(&self.link, crate::take::Load::Files(files));
                }
            }
            ExtAct::ShelfSendAllToTransfer => {
                if !self.st.ext.transfer_running {
                    self.handle_ext_act(ExtAct::ToggleTransfer);
                }
                if let Ok(t) = self.ext_rt.transfer.lock() {
                    for f in &self.st.ext.shelf_files {
                        let _ = t.add_web_share_file(std::path::Path::new(f));
                    }
                }
                self.say("檔案暫存架", "已全部加入手機 Web Drop 分享清單");
            }
            ExtAct::RefreshDiagnostics => {
                let awake = self.ext_rt.awake.lock().map(|a| a.is_active()).unwrap_or(false);
                let ip_count = veyntic_ext::transfer::list_local_rfc1918_interfaces().len();
                self.st.ext.diagnostics_report = veyntic_ext::diagnostics::build_diagnostic_report(
                    veyntic_ext::EXT_VERSION,
                    self.st.ext.transfer_running,
                    awake,
                    self.st.ext.translate_running,
                    ip_count,
                    self.startup_ms,
                );
                self.dirty |= topic::VIEW;
            }
            ExtAct::CopyDiagnostics => {
                if self.st.ext.diagnostics_report.is_empty() {
                    self.handle_ext_act(ExtAct::RefreshDiagnostics);
                }
                let report = self.st.ext.diagnostics_report.clone();
                self.copy(&report);
                self.say("唯讀診斷報告", "已複製到剪貼簿");
            }
            ExtAct::AppendInboxNote(text) => {
                match veyntic_ext::inbox::append_inbox_note(self.ext_rt.settings.inbox_note_path.as_deref(), &text) {
                    Ok(p) => self.say("快速收件匣", &format!("已寫入：{}", p.file_name().and_then(|s| s.to_str()).unwrap_or("Veyntic-Inbox.md"))),
                    Err(e) => self.say("寫入收件匣失敗", &e),
                }
            }
            ExtAct::StashTransform(id, op) => {
                let text = self.st.stash.get(id).and_then(|i| match &i.kind {
                    smooth_core::stash::StashKind::Text(t) => Some(t.clone()),
                    _ => None,
                });
                if let Some(t) = text {
                    match smooth_core::text_ops::transform(&t, op) {
                        Ok(out) => {
                            self.copy(&out);
                            self.say("剪貼簿轉換", &format!("已完成「{}」並複製", op.label()));
                        }
                        Err(e) => self.say("剪貼簿轉換失敗", e),
                    }
                }
            }
            ExtAct::PasteQueueAdd(id) => {
                self.st.ext.paste_queue.push_back(id);
                self.say("順序貼上佇列", &format!("已加入（目前 {} 筆）", self.st.ext.paste_queue.len()));
                self.dirty |= topic::VIEW;
            }
            ExtAct::PasteQueueNext => {
                if let Some(id) = self.st.ext.paste_queue.pop_front() {
                    self.paste(id);
                    self.dirty |= topic::VIEW;
                }
            }
            ExtAct::PasteQueueClear => {
                self.st.ext.paste_queue.clear();
                self.dirty |= topic::VIEW;
            }
            // === v3.9.0 新增動作 ===
            ExtAct::BindProfileToTopology(name, multi) => {
                if multi {
                    self.ext_rt.settings.profile_multi_screen = name.clone();
                    self.st.ext.profile_multi_screen = name.clone();
                    self.say("情境配置檔", &format!("已將「{name}」設為多螢幕預設"));
                } else {
                    self.ext_rt.settings.profile_single_screen = name.clone();
                    self.st.ext.profile_single_screen = name.clone();
                    self.say("情境配置檔", &format!("已將「{name}」設為單螢幕預設"));
                }
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::StartQuickReminder(secs, label) => {
                self.st.ext.timer_reminder_label = Some(label.clone());
                self.st.timer = Some(Timer {
                    total: secs.max(5) as i64,
                    ends: std::time::Instant::now() + std::time::Duration::from_secs(secs.max(5)),
                    paused: None,
                    focus: false,
                });
                self.after(Tick::Second, 1000);
                if self.st.ext.timer_corner_enabled {
                    veyntic_ext::mini_widgets::set_timer_corner(true, secs, &label);
                }
                self.close(false);
                self.say("定時提醒已啟動", &format!("{label}（{}）", smooth_core::i18n::exact(secs.max(5) as i64)));
            }
            ExtAct::ToggleTodoSubtask(todo_idx, sub_idx) => {
                if let Some(todo) = self.st.todos.get_mut(todo_idx) {
                    if let Some(sub) = todo.subtasks.get_mut(sub_idx) {
                        sub.done = !sub.done;
                        self.unsaved.todos = true;
                        self.after(Tick::Save, 400);
                        self.dirty |= topic::VIEW;
                    }
                }
            }
            ExtAct::CycleTodoRepeat(todo_idx) => {
                if let Some(todo) = self.st.todos.get_mut(todo_idx) {
                    todo.repeat = todo.repeat.next();
                    self.unsaved.todos = true;
                    self.after(Tick::Save, 400);
                    self.dirty |= topic::VIEW;
                }
            }
            ExtAct::ToggleWorklog => {
                self.ext_rt.settings.worklog_enabled = !self.ext_rt.settings.worklog_enabled;
                self.st.ext.worklog_enabled = self.ext_rt.settings.worklog_enabled;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ExportTodayWorklog => {
                match veyntic_ext::worklog::read_today_markdown() {
                    Ok(md) => {
                        self.copy(&md);
                        self.say("今日工作回顧", "已複製今日 Markdown 工作誌至剪貼簿");
                    }
                    Err(e) => self.say("讀取工作誌失敗", &e),
                }
            }
            ExtAct::ToggleMeetingPreAlert => {
                self.ext_rt.settings.meeting_pre_alert_enabled = !self.ext_rt.settings.meeting_pre_alert_enabled;
                self.st.ext.meeting_pre_alert_enabled = self.ext_rt.settings.meeting_pre_alert_enabled;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::MergeRecentClips => {
                let n = self.st.ext.recent_multi_copy_count.clamp(2, 10);
                let mut lines = Vec::new();
                for item in self.st.stash.items.iter().take(n).rev() {
                    if let smooth_core::stash::StashKind::Text(t) = &item.kind {
                        let s = t.trim();
                        if !s.is_empty() {
                            lines.push(format!("- {s}"));
                        }
                    }
                }
                if lines.len() >= 2 {
                    self.copy(&lines.join("\n"));
                    self.st.ext.recent_multi_copy_count = 0;
                    self.recent_copy_stamps.clear();
                    self.say("智慧合併剪貼簿", &format!("已合併 {} 筆文字為清單並複製", lines.len()));
                }
                self.dirty |= topic::VIEW;
            }
            ExtAct::ShelfBatchRenamePrefix => {
                let paths: Vec<PathBuf> = self.st.ext.shelf_files.iter().map(PathBuf::from).collect();
                if paths.is_empty() {
                    self.say("批量改名", "請先在檔案暫存架加入檔案");
                    return;
                }
                let rule = veyntic_ext::batch_rename::RenameRule {
                    prefix: "Veyntic_".into(),
                    start_index: Some(1),
                    ..Default::default()
                };
                match veyntic_ext::batch_rename::preview_rename(&paths, &rule).and_then(|pairs| {
                    let undo = veyntic_ext::batch_rename::apply_rename(&pairs)?;
                    Ok((pairs, undo))
                }) {
                    Ok((pairs, undo)) => {
                        self.st.ext.shelf_files = pairs.iter().map(|(_, d)| d.to_string_lossy().to_string()).collect();
                        self.last_rename_undo = undo;
                        self.st.ext.last_rename_undo_available = !self.last_rename_undo.is_empty();
                        self.say("批量改名完成", &format!("已重新命名 {} 個檔案（可撤銷）", self.last_rename_undo.len()));
                    }
                    Err(e) => self.say("批量改名失敗", &e),
                }
                self.dirty |= topic::VIEW;
            }
            ExtAct::ShelfUndoRename => {
                let undo = std::mem::take(&mut self.last_rename_undo);
                self.st.ext.last_rename_undo_available = false;
                match veyntic_ext::batch_rename::undo_rename(&undo) {
                    Ok(n) => {
                        self.st.ext.shelf_files = undo.into_iter().map(|(_, o)| o.to_string_lossy().to_string()).collect();
                        self.say("批量改名復原", &format!("已還原 {n} 個檔案原名"));
                    }
                    Err(e) => self.say("復原改名失敗", &e),
                }
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleBossKey => {
                let own: Vec<isize> = self.screens.iter().map(|s| s.input).collect();
                match veyntic_ext::window_layout::toggle_boss_key(&own) {
                    Ok((hidden, count)) => {
                        self.st.ext.boss_hidden_active = hidden;
                        self.say("Boss Key", &if hidden { format!("已隱藏 {count} 個視窗") } else { format!("已還原 {count} 個視窗") });
                    }
                    Err(e) => self.say("Boss Key", &e),
                }
                self.dirty |= topic::VIEW;
            }
            ExtAct::JumpCursorNextMonitor => {
                match veyntic_ext::window_layout::jump_cursor_next_monitor() {
                    Ok(msg) => self.say("跨螢幕跳躍", &msg),
                    Err(e) => self.say("跨螢幕跳躍", &e),
                }
            }
            ExtAct::ToggleAppMonitorRules => {
                self.ext_rt.settings.app_monitor_rules_enabled = !self.ext_rt.settings.app_monitor_rules_enabled;
                self.st.ext.app_monitor_rules_enabled = self.ext_rt.settings.app_monitor_rules_enabled;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleMiniMediaCorner => {
                let next = !self.ext_rt.settings.mini_media_corner_enabled;
                self.ext_rt.settings.mini_media_corner_enabled = next;
                self.st.ext.mini_media_corner_enabled = next;
                self.ext_rt.save_settings();
                if next {
                    let show = self.st.track.is_some();
                    let title = self.st.track.as_ref().map(|x| x.title.clone()).unwrap_or_default();
                    let cover = self.st.track.as_ref().and_then(|x| x.cover.as_ref().map(|p| (p.w, p.h, p.bgra.clone())));
                    let tx = self.to.media.clone();
                    let cb = Arc::new(move || { let _ = tx.send(smooth_platform::media::Cmd::Toggle); });
                    veyntic_ext::mini_widgets::set_mini_media(show, &title, cover, Some(cb));
                } else {
                    veyntic_ext::mini_widgets::set_mini_media(false, "", None, None);
                }
                self.dirty |= topic::VIEW;
            }
            ExtAct::CycleAudioOutput => {
                let next_dev = {
                    let devs = &self.st.sound.devices;
                    if devs.len() < 2 {
                        None
                    } else {
                        let cur = devs.iter().position(|d| d.id == self.st.sound.device).unwrap_or(0);
                        let n = &devs[(cur + 1) % devs.len()];
                        Some((n.id.clone(), n.name.clone()))
                    }
                };
                if let Some((id, name)) = next_dev {
                    let _ = self.to.audio.send(smooth_platform::audio::Cmd::Device(id));
                    self.say("音訊輸出已切換", &name);
                } else {
                    self.say("音訊輸出切換", "目前僅偵測到 1 個播放裝置");
                }
            }
            ExtAct::ToggleMicIndicator => {
                let next = !self.ext_rt.settings.mic_indicator_enabled;
                self.ext_rt.settings.mic_indicator_enabled = next;
                self.st.ext.mic_indicator_enabled = next;
                self.ext_rt.save_settings();
                let _ = self.to.audio.send(smooth_platform::audio::Cmd::WatchMicrophones(next));
                if next {
                    let muted = self.st.sound.quiet.unwrap_or(false);
                    let tx = self.to.audio.clone();
                    let cb = Arc::new(move || { let _ = tx.send(smooth_platform::audio::Cmd::MuteMicrophones(!muted)); });
                    veyntic_ext::mini_widgets::set_mic_indicator(true, muted, Some(cb));
                } else {
                    veyntic_ext::mini_widgets::set_mic_indicator(false, false, None);
                }
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleMicMute => {
                let next_muted = !self.st.sound.quiet.unwrap_or(false);
                let _ = self.to.audio.send(smooth_platform::audio::Cmd::MuteMicrophones(next_muted));
                self.say("麥克風", if next_muted { "已全部靜音" } else { "已取消靜音" });
            }
            ExtAct::ToggleTimerCorner => {
                let next = !self.st.ext.timer_corner_enabled;
                self.st.ext.timer_corner_enabled = next;
                if next {
                    let secs = if let Some(t) = &self.st.timer {
                        t.left().as_secs()
                    } else {
                        let d = 300u64;
                        self.st.timer = Some(Timer {
                            total: d as i64,
                            ends: std::time::Instant::now() + std::time::Duration::from_secs(d),
                            paused: None,
                            focus: false,
                        });
                        self.after(Tick::Second, 1000);
                        d
                    };
                    let lbl = self.st.ext.timer_reminder_label.as_deref().unwrap_or("");
                    veyntic_ext::mini_widgets::set_timer_corner(true, secs, lbl);
                } else {
                    veyntic_ext::mini_widgets::set_timer_corner(false, 0, "");
                }
                self.dirty |= topic::VIEW | topic::TIMER;
            }
            ExtAct::ToggleSpotlight => {
                self.close(false);
                match veyntic_ext::presenter_tools::toggle_spotlight() {
                    Ok(on) => {
                        self.st.ext.spotlight_active = on;
                        self.say("聚光燈遮罩", if on { "已開啟（按 Esc 關閉）" } else { "已關閉" });
                    }
                    Err(e) => self.say("聚光燈失敗", &e),
                }
                self.dirty |= topic::VIEW;
            }
            ExtAct::StartScreenAnnotate => {
                self.close(false);
                let link = self.link.clone();
                veyntic_ext::presenter_tools::start_screen_annotate(move |res| {
                    match res {
                        Ok(msg) => link.send(Msg::ExtAsyncResult { kind: 0, title: "螢幕畫筆標註".into(), body: msg }),
                        Err(e) => link.send(Msg::ExtAsyncResult { kind: 0, title: "螢幕畫筆失敗".into(), body: e }),
                    }
                });
                self.say("螢幕畫筆標註", "拖曳畫線 · Shift 箭頭 · Ctrl 矩形 · 1/2/3 色 · Enter 複製");
            }
            ExtAct::CycleAmbientSound => {
                let player = veyntic_ext::shared_ambient();
                let next = player.current_preset().next();
                player.set_preset(next);
                self.st.ext.ambient_preset = next as u8;
                self.say("專注環境音", &format!("目前：{}", next.label()));
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleHeadsetLowBatteryAlert => {
                self.ext_rt.settings.headset_low_battery_alert_enabled = !self.ext_rt.settings.headset_low_battery_alert_enabled;
                self.st.ext.headset_low_battery_alert_enabled = self.ext_rt.settings.headset_low_battery_alert_enabled;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleTransferAutoClassify => {
                self.ext_rt.settings.transfer_auto_classify_ext = !self.ext_rt.settings.transfer_auto_classify_ext;
                self.st.ext.transfer_auto_classify_ext = self.ext_rt.settings.transfer_auto_classify_ext;
                self.ext_rt.save_settings();
                let tcfg = self.build_transfer_config();
                if let Ok(mut t) = self.ext_rt.transfer.lock() {
                    t.update_config(tcfg);
                }
                self.dirty |= topic::VIEW;
            }
            ExtAct::TogglePinPeer(fp) => {
                let list = &mut self.ext_rt.settings.pinned_transfer_peers;
                if let Some(pos) = list.iter().position(|x| x == &fp) {
                    list.remove(pos);
                } else {
                    list.push(fp);
                }
                self.st.ext.pinned_transfer_peers = list.clone();
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleTransferSound => {
                self.ext_rt.settings.transfer_sound_enabled = !self.ext_rt.settings.transfer_sound_enabled;
                self.st.ext.transfer_sound_enabled = self.ext_rt.settings.transfer_sound_enabled;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ComputeFileHash => {
                let Some(p) = self.st.ext.shelf_files.first().cloned() else {
                    self.say("檔案雜湊校驗", "請先將檔案加入暫存架，再點一次「雜湊」");
                    return;
                };
                let link = self.link.clone();
                let _ = std::thread::Builder::new().name("veyntic-sha256".into()).spawn(move || {
                    match veyntic_ext::updater::sha256::sha256_file(Path::new(&p)) {
                        Ok(hex) => {
                            let clip_expected = veyntic_ext::transfer::read_clipboard_text()
                                .ok()
                                .and_then(|t| veyntic_ext::updater::sha256::normalize_sha256(&t));
                            if let Some(exp) = clip_expected {
                                let ok = exp.eq_ignore_ascii_case(&hex);
                                let body = if ok {
                                    format!("完全吻合 ✓（{}…）", hex.chars().take(16).collect::<String>())
                                } else {
                                    format!("不一致 ✗（實際 {}…）", hex.chars().take(16).collect::<String>())
                                };
                                link.send(Msg::ExtAsyncResult { kind: 0, title: "SHA-256 比對結果".into(), body });
                            } else {
                                link.send(Msg::ExtAsyncResult { kind: 3, title: "SHA-256 校驗碼".into(), body: hex });
                            }
                        }
                        Err(e) => link.send(Msg::ExtAsyncResult { kind: 0, title: "計算雜湊失敗".into(), body: e }),
                    }
                });
                self.say("檔案雜湊校驗", "背景計算中…");
            }
            ExtAct::QuickImageCompressKb(kb) => {
                let Some(src_s) = self.st.ext.shelf_files.first().cloned() else {
                    self.say("圖片壓縮", "請先將圖片加入檔案暫存架");
                    return;
                };
                let link = self.link.clone();
                let _ = std::thread::Builder::new().name("veyntic-img-kb".into()).spawn(move || {
                    let src = PathBuf::from(&src_s);
                    let out = src.with_file_name(format!(
                        "{}_{kb}kb.jpg",
                        src.file_stem().and_then(|s| s.to_str()).unwrap_or("img")
                    ));
                    match veyntic_ext::transfer::image_tools::compress_image_to_target_kb(&src, &out, kb) {
                        Ok((p, bytes)) => link.send(Msg::ExtAsyncResult {
                            kind: 0,
                            title: "圖片壓縮完成".into(),
                            body: format!("{} ({:.0} KB)", p.file_name().and_then(|s| s.to_str()).unwrap_or(""), bytes as f64 / 1024.0),
                        }),
                        Err(e) => link.send(Msg::ExtAsyncResult { kind: 0, title: "圖片壓縮失敗".into(), body: e }),
                    }
                });
                self.say("圖片壓縮", "背景壓縮中…");
            }
            ExtAct::QuickImageGrid3x3 => {
                let Some(src_s) = self.st.ext.shelf_files.first().cloned() else {
                    self.say("九宮格切圖", "請先將圖片加入檔案暫存架");
                    return;
                };
                let link = self.link.clone();
                let _ = std::thread::Builder::new().name("veyntic-img-grid".into()).spawn(move || {
                    let src = PathBuf::from(&src_s);
                    let out_dir = src.parent().unwrap_or_else(|| Path::new(".")).join("grid_3x3");
                    match veyntic_ext::transfer::image_tools::slice_image_3x3_grid(&src, &out_dir) {
                        Ok(files) => link.send(Msg::ExtAsyncResult {
                            kind: 0,
                            title: "九宮格切圖完成".into(),
                            body: format!("已輸出 {} 張圖片至 grid_3x3/", files.len()),
                        }),
                        Err(e) => link.send(Msg::ExtAsyncResult { kind: 0, title: "九宮格切圖失敗".into(), body: e }),
                    }
                });
                self.say("九宮格切圖", "背景裁切中…");
            }
            ExtAct::PinQrFromText(txt) => {
                if let Ok(qr) = veyntic_ext::transfer::qrcode::encode_qr(txt.trim()) {
                    let _ = veyntic_ext::screen_pin::pin_qr_code(qr.size, &qr.modules);
                    self.say("離線 QR 浮窗", "雙擊或右鍵可關閉浮窗");
                } else {
                    self.say("QR 生成失敗", "內容過長或為空");
                }
            }
            ExtAct::PinQrFromClipboard => {
                if let Ok(txt) = veyntic_ext::transfer::read_clipboard_text() {
                    if !txt.trim().is_empty() {
                        self.handle_ext_act(ExtAct::PinQrFromText(txt));
                    } else {
                        self.say("離線 QR 浮窗", "剪貼簿目前沒有文字");
                    }
                }
            }
            ExtAct::ToggleNetworkDropAlert => {
                self.ext_rt.settings.network_drop_alert_enabled = !self.ext_rt.settings.network_drop_alert_enabled;
                self.st.ext.network_drop_alert_enabled = self.ext_rt.settings.network_drop_alert_enabled;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::RunLatencyCheck => {
                self.st.ext.latency_report = "測速中…".into();
                let link = self.link.clone();
                let _ = std::thread::Builder::new().name("veyntic-ping".into()).spawn(move || {
                    let report = veyntic_ext::diagnostics::measure_network_latency();
                    link.send(Msg::ExtAsyncResult { kind: 1, title: String::new(), body: report });
                });
                self.dirty |= topic::VIEW;
            }
            ExtAct::FetchPublicIpOnce => {
                self.st.ext.public_ip_report = "查詢中…".into();
                let link = self.link.clone();
                let _ = std::thread::Builder::new().name("veyntic-pubip".into()).spawn(move || {
                    let body = match veyntic_ext::diagnostics::fetch_public_ip_once() {
                        Ok(ip) => ip,
                        Err(e) => format!("查詢失敗：{e}"),
                    };
                    link.send(Msg::ExtAsyncResult { kind: 2, title: String::new(), body });
                });
                self.dirty |= topic::VIEW;
            }
            ExtAct::ExportThemeJson => {
                match serde_json::to_string_pretty(&self.st.cfg.look) {
                    Ok(json) => {
                        self.copy(&json);
                        self.say("主題配色包", "已匯出 JSON 並複製到剪貼簿");
                    }
                    Err(e) => self.say("匯出主題失敗", &format!("{e}")),
                }
            }
            ExtAct::ImportThemeJson => {
                if let Ok(txt) = veyntic_ext::transfer::read_clipboard_text() {
                    if let Ok(look) = serde_json::from_str::<smooth_core::config::Look>(&txt) {
                        self.set(|c| c.look = look);
                        self.say("主題配色包", "已從剪貼簿套用主題配色");
                    } else {
                        self.say("匯入主題失敗", "剪貼簿內容不是有效的 Look JSON");
                    }
                }
            }
            ExtAct::ToggleAutoThemeSchedule => {
                self.ext_rt.settings.auto_theme_schedule_enabled = !self.ext_rt.settings.auto_theme_schedule_enabled;
                self.st.ext.auto_theme_schedule_enabled = self.ext_rt.settings.auto_theme_schedule_enabled;
                self.last_auto_theme_slot = None;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::StepAutoThemeHour(is_light, delta) => {
                if is_light {
                    let v = (self.ext_rt.settings.auto_theme_light_hour as i32 + delta).rem_euclid(24) as u8;
                    self.ext_rt.settings.auto_theme_light_hour = v;
                    self.st.ext.auto_theme_light_hour = v;
                } else {
                    let v = (self.ext_rt.settings.auto_theme_dark_hour as i32 + delta).rem_euclid(24) as u8;
                    self.ext_rt.settings.auto_theme_dark_hour = v;
                    self.st.ext.auto_theme_dark_hour = v;
                }
                self.last_auto_theme_slot = None;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleLowBatterySaver => {
                self.ext_rt.settings.low_battery_saver_enabled = !self.ext_rt.settings.low_battery_saver_enabled;
                self.st.ext.low_battery_saver_enabled = self.ext_rt.settings.low_battery_saver_enabled;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::PickCustomPillBadge => {
                if let Some(p) = crate::pick::picture() {
                    let pb = PathBuf::from(&p);
                    self.ext_rt.settings.custom_pill_badge_path = Some(pb.clone());
                    self.st.ext.custom_pill_badge_path = Some(p.clone());
                    if let Ok(px) = smooth_platform::image::load(&p, 64) {
                        self.st.icons.borrow_mut().insert(
                            "custom:pill_badge".into(),
                            Some(smooth_compose::Bitmap::new(px.w, px.h, px.bgra)),
                        );
                    }
                    self.ext_rt.save_settings();
                    self.dirty |= topic::PILL | topic::VIEW;
                }
            }
            ExtAct::ClearCustomPillBadge => {
                self.ext_rt.settings.custom_pill_badge_path = None;
                self.st.ext.custom_pill_badge_path = None;
                self.st.icons.borrow_mut().remove("custom:pill_badge");
                self.ext_rt.save_settings();
                self.dirty |= topic::PILL | topic::VIEW;
            }
            ExtAct::UndoConfigChange => {
                if let Some(prev) = self.config_undo_stack.pop() {
                    self.st.ext.config_undo_count = self.config_undo_stack.len();
                    self.in_config_undo = true;
                    self.set(|c| *c = prev);
                    self.in_config_undo = false;
                    self.say("設定已復原", "已退回上一步設定");
                }
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleTwHolidayCapsule => {
                let next = !self.ext_rt.settings.tw_holiday_capsule_enabled;
                self.ext_rt.settings.tw_holiday_capsule_enabled = next;
                self.st.ext.tw_holiday_capsule_enabled = next;
                if next {
                    let custom: Vec<smooth_core::tw_calendar::Anniversary> = self
                        .ext_rt
                        .settings
                        .tw_custom_anniversaries
                        .iter()
                        .map(|(n, m, d)| smooth_core::tw_calendar::Anniversary { name: n.clone(), month: *m, day: *d })
                        .collect();
                    self.st.ext.tw_holiday_label = smooth_core::tw_calendar::capsule_label(self.st.today(), &custom);
                } else {
                    self.st.ext.tw_holiday_label.clear();
                }
                self.ext_rt.save_settings();
                self.dirty |= topic::PILL | topic::VIEW;
            }
            ExtAct::TogglePowerChangeToast => {
                self.ext_rt.settings.power_change_toast_enabled = !self.ext_rt.settings.power_change_toast_enabled;
                self.st.ext.power_change_toast_enabled = self.ext_rt.settings.power_change_toast_enabled;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::ExportBackupBundle => {
                let dest = config::ext_data_dir().join("veyntic-backup.json");
                let cfg_path = crate::app::file("config.toml");
                match veyntic_ext::backup::export_backup_to(&cfg_path, &dest) {
                    Ok(sz) => {
                        self.copy(&dest.to_string_lossy());
                        self.say("備份已完成", &format!("已匯出 {:.1} KB（不含金鑰）並複製路徑", sz as f64 / 1024.0));
                    }
                    Err(e) => self.say("備份失敗", &e),
                }
            }
            ExtAct::ImportBackupBundle => {
                let src = config::ext_data_dir().join("veyntic-backup.json");
                let cfg_path = crate::app::file("config.toml");
                match veyntic_ext::backup::import_backup_from(&cfg_path, &src) {
                    Ok(msg) => {
                        self.st.ext.saved_profiles = veyntic_ext::profiles::list_profiles();
                        self.st.ext.saved_layouts = veyntic_ext::window_layout::list_layout_snapshots().into_iter().map(|l| l.name).collect();
                        self.say("還原備份成功", &msg);
                    }
                    Err(e) => self.say("還原備份失敗", &e),
                }
                self.dirty |= topic::VIEW;
            }
            ExtAct::ToggleClipAiAssist => {
                self.ext_rt.settings.clipboard_ai_assist_enabled = !self.ext_rt.settings.clipboard_ai_assist_enabled;
                self.st.ext.clipboard_ai_assist_enabled = self.ext_rt.settings.clipboard_ai_assist_enabled;
                self.ext_rt.save_settings();
                self.dirty |= topic::VIEW;
            }
            ExtAct::StashAiAssist(id, translate) => {
                let text = self.st.stash.get(id).and_then(|i| match &i.kind {
                    smooth_core::stash::StashKind::Text(t) => Some(t.clone()),
                    _ => None,
                });
                if let Some(t) = text {
                    let mode = if translate {
                        veyntic_ext::ai_assist::AiAssistMode::TranslateZhTw
                    } else {
                        veyntic_ext::ai_assist::AiAssistMode::Summarize
                    };
                    let link = self.link.clone();
                    self.say("AI 處理中", "正在呼叫 Gemini…");
                    let _ = std::thread::Builder::new().name("veyntic-ai-assist".into()).spawn(move || {
                        match veyntic_ext::ai_assist::run_gemini_text_assist(&t, mode) {
                            Ok(out) => link.send(Msg::ExtAsyncResult { kind: 3, title: "AI 結果".into(), body: out }),
                            Err(e) => link.send(Msg::ExtAsyncResult { kind: 0, title: "AI 處理失敗".into(), body: e }),
                        }
                    });
                }
            }
            ExtAct::ScreenOcrTableCapture(as_csv) => {
                self.close(false);
                let link = self.link.clone();
                veyntic_ext::region_capture::capture_region_async(move |opt| {
                    if let Some(reg) = opt {
                        match veyntic_ext::ocr::recognize_bgra_words(reg.w as u32, reg.h as u32, &reg.bgra) {
                            Ok(words) => {
                                let table = veyntic_ext::ocr::cluster_words_to_table(&words);
                                let out = if as_csv {
                                    veyntic_ext::ocr::format_table_csv(&table)
                                } else {
                                    veyntic_ext::ocr::format_table_markdown(&table)
                                };
                                if !out.trim().is_empty() {
                                    link.send(Msg::ExtAsyncResult { kind: 3, title: "OCR 表格辨識".into(), body: out });
                                } else {
                                    link.send(Msg::ExtAsyncResult { kind: 0, title: "OCR 表格辨識".into(), body: "未偵測到文字內容".into() });
                                }
                            }
                            Err(e) => link.send(Msg::ExtAsyncResult { kind: 0, title: "OCR 辨識失敗".into(), body: e }),
                        }
                    }
                });
                self.say("OCR 表格辨識", "框選表格後結果將自動複製至剪貼簿");
            }
            ExtAct::FillSearchQuery(q) => {
                self.st.drafts.insert(Field::Search, TextBox::new(&q));
                self.set_field(Some(Field::Search));
                self.edited(Field::Search);
            }
            ExtAct::RemoveRecentSearch(target) => {
                self.st.habits.remove_recent(&target);
                self.unsaved.habits = true;
                self.after(Tick::Save, 400);
                self.dirty |= topic::SEARCH | topic::VIEW;
            }
            ExtAct::ClearRecentSearches => {
                self.st.habits.clear_recent();
                self.unsaved.habits = true;
                self.after(Tick::Save, 400);
                self.dirty |= topic::SEARCH | topic::VIEW;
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
                    if !self.st.ext.transfer_running {
                        return;
                    }
                    let res = self.ext_rt.transfer.lock().ok().map(|t| t.add_web_share_text(&text));
                    match res {
                        Some(Ok(item)) => {
                            self.clear_staged_transfer();
                            self.st.ext.staged_transfer = Some(StagedTransferUi::Text {
                                text,
                                web_share_id: Some(item.id),
                            });
                            self.st.ext.transfer_text_open = false;
                            self.st.ext.transfer_peers_open = true;
                            if !self.st.ext.transfer_peers.is_empty() {
                                self.st.ext.transfer_qr_open = false;
                            }
                            self.say("文字已就緒", "請點選下方目標裝置傳送（手機掃碼亦可複製）");
                            self.st.drafts.insert(Field::TransferText, TextBox::default());
                            self.set_field(None);
                        }
                        Some(Err(e)) => self.say("分享文字失敗", &e),
                        None => self.say("分享文字失敗", "無法存取快傳服務狀態。"),
                    }
                    self.dirty |= topic::VIEW | topic::EDIT;
                }
            }
            Field::InboxNote => {
                if !text.is_empty() {
                    self.handle_ext_act(ExtAct::AppendInboxNote(text));
                    self.st.drafts.insert(Field::InboxNote, TextBox::default());
                    self.dirty |= topic::VIEW | topic::EDIT;
                }
            }
            Field::ClipIgnoreExe => {
                let val = exe_basename_lower(&text);
                if !val.is_empty() && !self.ext_rt.settings.clipboard_ignore_exes.iter().any(|x| x.eq_ignore_ascii_case(&val)) {
                    self.ext_rt.settings.clipboard_ignore_exes.push(val);
                    self.st.ext.clipboard_ignore_exes = self.ext_rt.settings.clipboard_ignore_exes.clone();
                    self.ext_rt.save_settings();
                    self.st.drafts.insert(Field::ClipIgnoreExe, TextBox::default());
                    self.dirty |= topic::VIEW | topic::EDIT;
                }
            }
            Field::ProfileName => {
                if !text.is_empty() {
                    if let Ok(toml_text) = self.st.cfg.text() {
                        match veyntic_ext::profiles::save_profile(&text, &toml_text) {
                            Ok(safe) => {
                                self.st.ext.saved_profiles = veyntic_ext::profiles::list_profiles();
                                self.st.drafts.insert(Field::ProfileName, TextBox::default());
                                self.say("工作列配置檔", &format!("已儲存：{safe}"));
                                self.dirty |= topic::VIEW | topic::EDIT;
                            }
                            Err(e) => self.say("儲存配置檔失敗", &e),
                        }
                    }
                }
            }
            Field::Palette => {
                let items = crate::views::palette::palette_items(&self.st, &text);
                if let Some(hit) = items.get(self.st.selected.min(items.len().saturating_sub(1))) {
                    let act = hit.act.clone();
                    self.st.drafts.insert(Field::Palette, TextBox::default());
                    self.close(false);
                    let at = crate::acts::At { monitor: self.here(), slot: crate::overlay::Slot::Pop, from: smooth_core::rect(0.0, 0.0, 0.0, 0.0), x: 0.0, y: 0.0 };
                    self.act(act, at);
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
