//! #36 防休眠保持喚醒控制器（Awake / Caffeine）
//! 採用單一 Win32 API `SetThreadExecutionState`，零背景執行緒、退出時自動還原。

use std::time::{Duration, Instant};
use windows::Win32::System::Power::{
    SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
};

/// 防休眠狀態控制器（預設關閉）。
#[derive(Debug, Default)]
pub struct AwakeController {
    active: bool,
    expires_at: Option<Instant>,
}

impl AwakeController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// 取得剩餘秒數（`None` 表示未啟用或為永久保持喚醒）。
    pub fn remaining_secs(&self) -> Option<u64> {
        if !self.active {
            return None;
        }
        self.expires_at
            .map(|exp| exp.saturating_duration_since(Instant::now()).as_secs())
    }

    /// 啟用保持喚醒（`duration = None` 為持續喚醒直到手動關閉或退出程式）。
    pub fn enable(&mut self, duration: Option<Duration>) {
        self.active = true;
        self.expires_at = duration.map(|d| Instant::now() + d);
        unsafe {
            let _ = SetThreadExecutionState(
                ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED,
            );
        }
    }

    /// 停用保持喚醒並恢復 Windows 預設電源逾時。
    pub fn disable(&mut self) {
        if self.active || self.expires_at.is_some() {
            self.active = false;
            self.expires_at = None;
            unsafe {
                let _ = SetThreadExecutionState(ES_CONTINUOUS);
            }
        }
    }

    /// 檢查定時喚醒是否已到期；若到期自動解除並回傳 `true`。
    pub fn tick(&mut self) -> bool {
        if let Some(exp) = self.expires_at {
            if Instant::now() >= exp {
                self.disable();
                return true;
            }
        }
        false
    }
}

impl Drop for AwakeController {
    fn drop(&mut self) {
        self.disable();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn awake_timer_state_machine() {
        let mut c = AwakeController::new();
        assert!(!c.is_active());
        c.enable(Some(Duration::from_millis(20)));
        assert!(c.is_active());
        assert!(c.remaining_secs().is_some());
        std::thread::sleep(Duration::from_millis(35));
        assert!(c.tick());
        assert!(!c.is_active());
        assert!(c.remaining_secs().is_none());
    }
}
