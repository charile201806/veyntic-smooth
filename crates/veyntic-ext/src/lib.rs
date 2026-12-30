//! Veyntic Smooth 擴充門面（`veyntic-ext`）
//! 統一 re-export `veyntic_sys` 與 `veyntic_net`，並集中管理擴充執行期物件與崩潰安全還原。

pub use veyntic_net as net;
pub use veyntic_sys as sys;

pub use veyntic_net::{lyrics, transfer, translate};
pub use veyntic_sys::{ai_quota, config, power, toast_suppress, updater, window_rules};

use std::sync::{Arc, Mutex, OnceLock};

pub const EXT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 全域 SmartPower 控制器參考（供 `panic` hook、更新前退出與程式關閉時執行 `restore_all()`）。
static POWER_SINGLETON: OnceLock<Arc<Mutex<power::SmartPowerController>>> = OnceLock::new();
/// 全域原生通知橫幅抑制器（供 `panic` hook 與程式關閉時安全釋放 WinEventHook）。
static TOAST_SUPPRESS_SINGLETON: OnceLock<Arc<Mutex<toast_suppress::ToastSuppressor>>> = OnceLock::new();

/// 取得（或初始化）全域 SmartPower 控制器（首次初始化會自動復原殘留的 `smartpower-undo.json`）。
pub fn shared_power() -> Arc<Mutex<power::SmartPowerController>> {
    Arc::clone(POWER_SINGLETON.get_or_init(|| Arc::new(Mutex::new(power::SmartPowerController::new()))))
}

/// 取得（或初始化）全域原生右下角通知橫幅抑制器（預設關閉零執行緒）。
pub fn shared_toast_suppressor() -> Arc<Mutex<toast_suppress::ToastSuppressor>> {
    Arc::clone(TOAST_SUPPRESS_SINGLETON.get_or_init(|| Arc::new(Mutex::new(toast_suppress::ToastSuppressor::new()))))
}

/// 程式正常結束、更新重啟或異常崩潰時的安全還原入口：確保 SmartPower 與原生通知 Hook 全數復原。
pub fn emergency_restore() {
    if let Some(sup) = TOAST_SUPPRESS_SINGLETON.get() {
        if let Ok(mut guard) = sup.lock() {
            guard.stop();
        }
    }
    if let Some(ctrl) = POWER_SINGLETON.get() {
        if let Ok(mut guard) = ctrl.lock() {
            let _ = guard.restore_all();
        }
    }
}

/// 單一實例持有的擴充執行期狀態容器（按需啟停，未開啟時零背景執行緒與零網路連接埠）。
pub struct ExtRuntime {
    pub settings: config::ExtSettings,
    pub power: Arc<Mutex<power::SmartPowerController>>,
    pub toast_suppressor: Arc<Mutex<toast_suppress::ToastSuppressor>>,
    pub transfer: Arc<Mutex<transfer::TransferManager>>,
    pub translate: translate::LiveTranslateController,
    pub lyrics: lyrics::LyricsController,
    pub available_release: Option<updater::ResolvedRelease>,
}

impl ExtRuntime {
    /// 載入設定並初始化各擴充控制器（不主動啟動任何耗能背景服務）。
    pub fn load() -> Self {
        let settings = config::load_settings();
        let power = shared_power();
        let toast_suppressor = shared_toast_suppressor();
        if settings.suppress_windows_toast_banners {
            if let Ok(mut s) = toast_suppressor.lock() {
                s.set_enabled(true);
            }
        }
        let mut tcfg = transfer::TransferConfig::default();
        if !settings.transfer_device_name.trim().is_empty() {
            tcfg.device_name = settings.transfer_device_name.clone();
        }
        if let Some(dir) = &settings.transfer_save_dir {
            tcfg.receive_dir = dir.clone();
        }
        let mut lyrics = lyrics::LyricsController::new();
        if settings.music_lyrics_enabled {
            lyrics.start();
        }
        Self {
            settings,
            power,
            toast_suppressor,
            transfer: Arc::new(Mutex::new(transfer::TransferManager::new(tcfg))),
            translate: translate::LiveTranslateController::new(),
            lyrics,
            available_release: None,
        }
    }

    /// 原子儲存目前擴充設定至 `%LOCALAPPDATA%\VeynticSmooth\ext-settings.json`。
    pub fn save_settings(&self) {
        let _ = config::save_settings(&self.settings);
    }

    /// 是否有任一背景服務正在運行（決定是否需要按需輪詢更新 UI）。
    pub fn any_service_active(&self) -> bool {
        let power_active = self
            .power
            .lock()
            .map(|p| p.auto_epp_enabled || p.auto_bg_throttle_enabled)
            .unwrap_or(false);
        let transfer_active = self.transfer.lock().map(|t| t.is_running()).unwrap_or(false);
        power_active || transfer_active || self.translate.is_active() || (self.settings.music_lyrics_enabled && self.lyrics.is_running())
    }

    /// 關閉所有擴充背景服務並強制執行 SmartPower 全還原。
    pub fn shutdown(&mut self) {
        self.lyrics.stop();
        self.translate.stop();
        if let Ok(mut t) = self.transfer.lock() {
            t.stop();
        }
        emergency_restore();
    }
}
