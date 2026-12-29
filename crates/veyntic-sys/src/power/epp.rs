//! 處理器能源偏好（EPP）讀寫與自動微調策略
//! 嚴守紅線：
//! - 絕不切換 Windows 電源計畫（僅讀寫目前作用中電源計畫的 EPP 子設定，且僅在確認仍為同一計畫時重新套用）；
//! - 絕不修改螢幕亮度與螢幕更新率；
//! - 電池且 CPU <= 20% 連續滿 60 秒自動微調 EPP +10（上限 60），插電或 CPU >= 35% 立即還原並冷卻 120 秒。

use windows::core::GUID;
use windows::Win32::Foundation::{FILETIME, LocalFree, HLOCAL};
use windows::Win32::System::Power::{
    GetSystemPowerStatus, PowerGetActiveScheme, PowerReadACValueIndex, PowerReadDCValueIndex,
    PowerSetActiveScheme, PowerWriteACValueIndex, PowerWriteDCValueIndex, SYSTEM_POWER_STATUS,
};
use windows::Win32::System::Threading::GetSystemTimes;

/// 處理器子群組 GUID (`54533251-82be-4824-96c1-47b60b740d00`)
const SUB_PROCESSOR: GUID = GUID::from_u128(0x54533251_82be_4824_96c1_47b60b740d00);
/// 處理器效能能源偏好原則 GUID (`36687f9e-e3a5-4dbf-b1dc-15eb381c6863`)
const SETTING_EPP: GUID = GUID::from_u128(0x36687f9e_e3a5_4dbf_b1dc_15eb381c6863);

/// 處理器 EPP 手動目標段位
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EppProfile {
    /// 節能微調（現值 < 60 時 +15，上限 60，不降頻鎖死、不改亮度）
    Eco,
    /// 平衡（還原目前電源計畫原本 EPP）
    Balanced,
    /// 效能釋放（目標 EPP = min(現值, 15)，停留於原計畫、不改亮度）
    Performance,
}

/// 系統電源線狀態
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerLineSnapshot {
    /// `Some(true)` = 插電 (AC)、`Some(false)` = 使用電池 (DC)、`None` = 無電池或未知
    pub on_ac: Option<bool>,
    pub has_battery: bool,
}

/// 電池低負載自動 EPP 微調狀態機（純邏輯，與 OS 隔離以便單元測試）
#[derive(Debug, Default, Clone)]
pub struct EppPolicyState {
    last_sec: Option<f64>,
    low_since_sec: Option<f64>,
    cooldown_until_sec: f64,
}

impl EppPolicyState {
    pub fn new() -> Self {
        Self {
            last_sec: None,
            low_since_sec: None,
            cooldown_until_sec: f64::NEG_INFINITY,
        }
    }

    pub fn reset(&mut self) {
        self.last_sec = None;
        self.low_since_sec = None;
        self.cooldown_until_sec = f64::NEG_INFINITY;
    }

    /// 決策是否應套用電池低負載 EPP 微調（+10 上限 60）。
    /// - 僅在電池模式 (`on_ac == Some(false)`) 且 `cpu_percent <= 20.0` 持續滿 60 秒且不在冷卻期時回傳 `true`。
    /// - 若插電 (`on_ac != Some(false)`)、CPU `>= 35.0` 或取樣時間斷層（> 40 秒），立即回傳 `false`；
    ///   若當下正處於微調狀態 (`currently_active`)，同時進入 120 秒冷卻期。
    pub fn decide(
        &mut self,
        now_sec: f64,
        on_ac: Option<bool>,
        cpu_percent: Option<f64>,
        currently_active: bool,
    ) -> bool {
        let gap = match self.last_sec {
            Some(prev) => !(now_sec - prev > 0.0 && now_sec - prev <= 40.0),
            None => false,
        };
        self.last_sec = Some(now_sec);

        let invalid_or_high = match cpu_percent {
            Some(c) => !(0.0..=100.0).contains(&c) || c >= 35.0,
            None => true,
        };

        if gap || on_ac != Some(false) || invalid_or_high {
            self.low_since_sec = None;
            if currently_active {
                self.cooldown_until_sec = now_sec + 120.0;
            }
            return false;
        }

        if currently_active {
            return true;
        }

        let cpu = cpu_percent.unwrap_or(100.0);
        if cpu <= 20.0 {
            let since = *self.low_since_sec.get_or_insert(now_sec);
            (now_sec - since >= 60.0) && (now_sec >= self.cooldown_until_sec)
        } else {
            self.low_since_sec = None;
            false
        }
    }
}

/// 計算電池自動微調的目標 EPP（+10，上限 60）；若現值已達 60 以上則回傳 `None` 不重複微調。
pub const fn compute_auto_epp_target(current_epp: u32) -> Option<u32> {
    if current_epp >= 60 {
        None
    } else {
        let next = current_epp.saturating_add(10);
        Some(if next > 60 { 60 } else { next })
    }
}

/// 計算手動段位的目標 EPP
pub const fn compute_manual_epp_target(profile: EppProfile, current_epp: u32) -> u32 {
    match profile {
        EppProfile::Eco => {
            if current_epp < 60 {
                let next = current_epp.saturating_add(15);
                if next > 60 { 60 } else { next }
            } else {
                current_epp
            }
        }
        EppProfile::Balanced => current_epp,
        EppProfile::Performance => {
            if current_epp > 15 {
                15
            } else {
                current_epp
            }
        }
    }
}

/// 查詢目前 Windows 電源線與電池狀態
pub fn query_power_line() -> PowerLineSnapshot {
    let mut st = SYSTEM_POWER_STATUS::default();
    let ok = unsafe { GetSystemPowerStatus(&mut st) }.is_ok();
    if !ok {
        return PowerLineSnapshot {
            on_ac: None,
            has_battery: false,
        };
    }
    // BatteryFlag: 128 = NoSystemBattery, 255 = Unknown
    let has_battery = (st.BatteryFlag & 128) == 0 && st.BatteryFlag != 255;
    let on_ac = if !has_battery {
        Some(true)
    } else {
        match st.ACLineStatus {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    };
    PowerLineSnapshot { on_ac, has_battery }
}

/// 取得目前作用中的 Windows 電源計畫 GUID
pub fn get_active_scheme() -> Option<GUID> {
    unsafe {
        let mut ptr: *mut GUID = std::ptr::null_mut();
        let err = PowerGetActiveScheme(None, &mut ptr);
        if err.0 != 0 || ptr.is_null() {
            return None;
        }
        let guid = *ptr;
        let _ = LocalFree(Some(HLOCAL(ptr as _)));
        Some(guid)
    }
}

/// 將 GUID 格式化為標準連字號字串
pub fn format_guid(g: &GUID) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

/// 解析標準連字號 GUID 字串
pub fn parse_guid(s: &str) -> Option<GUID> {
    let hex: String = s.trim().trim_matches(|c| c == '{' || c == '}').replace('-', "");
    if hex.len() != 32 {
        return None;
    }
    let val = u128::from_str_radix(&hex, 16).ok()?;
    Some(GUID::from_u128(val))
}

/// 讀取指定電源計畫在 AC 或 DC 下的處理器 EPP 值（0–100）
pub fn read_epp(scheme: &GUID, on_ac: bool) -> Option<u32> {
    unsafe {
        let mut value: u32 = 0;
        let err_code: u32 = if on_ac {
            PowerReadACValueIndex(
                None,
                Some(scheme),
                Some(&SUB_PROCESSOR),
                Some(&SETTING_EPP),
                &mut value,
            )
            .0
        } else {
            PowerReadDCValueIndex(
                None,
                Some(scheme),
                Some(&SUB_PROCESSOR),
                Some(&SETTING_EPP),
                &mut value,
            )
        };
        (err_code == 0).then_some(value)
    }
}

/// 寫入目前電源計畫的處理器 EPP 並回讀驗證。
/// 嚴守紅線：僅允許對同一作用中電源計畫寫入，絕不切換至其他電源計畫！
pub fn write_epp_and_verify(scheme: &GUID, on_ac: bool, new_epp: u32) -> Result<u32, String> {
    let clamped = new_epp.min(100);
    unsafe {
        let err_code: u32 = if on_ac {
            PowerWriteACValueIndex(
                None,
                scheme,
                Some(&SUB_PROCESSOR),
                Some(&SETTING_EPP),
                clamped,
            )
            .0
        } else {
            PowerWriteDCValueIndex(
                None,
                scheme,
                Some(&SUB_PROCESSOR),
                Some(&SETTING_EPP),
                clamped,
            )
        };
        if err_code != 0 {
            return Err(format!("Windows 拒絕修改 EPP（錯誤碼 {err_code}）"));
        }
        // 僅在確認系統目前計畫仍是同一個 scheme 時重新整理該計畫讓 EPP 立即生效
        if get_active_scheme().as_ref() == Some(scheme) {
            let _ = PowerSetActiveScheme(None, Some(scheme));
        }
    }
    let verified = read_epp(scheme, on_ac).ok_or_else(|| "寫入 EPP 後回讀驗證失敗".to_string())?;
    if verified != clamped {
        return Err(format!(
            "EPP 回讀驗證不符：預期 {clamped}，實際 {verified}"
        ));
    }
    Ok(verified)
}

/// 系統 CPU 使用率取樣器（透過 `GetSystemTimes` 計算區間百分比）
#[derive(Debug, Default)]
pub struct CpuSampler {
    last_idle: u64,
    last_total: u64,
    last_percent: Option<f64>,
}

impl CpuSampler {
    pub fn sample(&mut self) -> Option<f64> {
        let (mut idle_ft, mut kernel_ft, mut user_ft) =
            (FILETIME::default(), FILETIME::default(), FILETIME::default());
        let ok = unsafe {
            GetSystemTimes(Some(&mut idle_ft), Some(&mut kernel_ft), Some(&mut user_ft))
        }
        .is_ok();
        if !ok {
            return self.last_percent;
        }
        let idle = filetime_to_u64(idle_ft);
        let total = filetime_to_u64(kernel_ft).saturating_add(filetime_to_u64(user_ft));
        if self.last_total != 0 && total > self.last_total {
            let delta_total = total - self.last_total;
            let delta_idle = idle.saturating_sub(self.last_idle);
            let busy = 1.0 - (delta_idle as f64 / delta_total as f64);
            self.last_percent = Some((busy * 100.0).clamp(0.0, 100.0));
        }
        self.last_idle = idle;
        self.last_total = total;
        self.last_percent
    }
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epp_policy_requires_60s_low_cpu_on_battery_and_120s_cooldown() {
        let mut policy = EppPolicyState::new();

        // t=0: 電池低負載開始計時，尚未滿 60 秒
        assert!(!policy.decide(0.0, Some(false), Some(15.0), false));
        assert!(!policy.decide(30.0, Some(false), Some(18.0), false));
        assert!(!policy.decide(59.0, Some(false), Some(20.0), false));
        // t=60: 滿 60 秒，觸發微調
        assert!(policy.decide(60.0, Some(false), Some(19.0), false));
        // 啟動後 CPU 在 21%~34% 之間維持啟用（滯後區間）
        assert!(policy.decide(75.0, Some(false), Some(28.0), true));
        // t=90: CPU >= 35%，立即還原並進入 120 秒冷卻（冷卻至 t=210）
        assert!(!policy.decide(90.0, Some(false), Some(36.0), true));

        // 冷卻期間即使低負載滿 60 秒也不得重新觸發
        assert!(!policy.decide(100.0, Some(false), Some(10.0), false));
        assert!(!policy.decide(130.0, Some(false), Some(10.0), false));
        assert!(!policy.decide(165.0, Some(false), Some(10.0), false));
        assert!(!policy.decide(200.0, Some(false), Some(10.0), false));
        // t=210: 冷卻期滿且已持續低負載超過 60 秒，可再次觸發
        assert!(policy.decide(210.0, Some(false), Some(10.0), false));

        // 插電立即解除
        assert!(!policy.decide(220.0, Some(true), Some(5.0), true));
    }

    #[test]
    fn epp_target_calculations_respect_bounds() {
        assert_eq!(compute_auto_epp_target(30), Some(40));
        assert_eq!(compute_auto_epp_target(55), Some(60));
        assert_eq!(compute_auto_epp_target(60), None);
        assert_eq!(compute_auto_epp_target(80), None);

        assert_eq!(compute_manual_epp_target(EppProfile::Eco, 30), 45);
        assert_eq!(compute_manual_epp_target(EppProfile::Eco, 50), 60);
        assert_eq!(compute_manual_epp_target(EppProfile::Performance, 50), 15);
        assert_eq!(compute_manual_epp_target(EppProfile::Performance, 10), 10);
    }

    #[test]
    fn guid_format_and_parse_roundtrip() {
        let formatted = format_guid(&SETTING_EPP);
        assert_eq!(formatted, "36687f9e-e3a5-4dbf-b1dc-15eb381c6863");
        assert_eq!(parse_guid(&formatted), Some(SETTING_EPP));
    }
}
