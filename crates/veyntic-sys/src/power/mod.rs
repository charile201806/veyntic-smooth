//! SmartPower 智慧省電模組
//! 嚴守三條紅線：
//! 1. 絕不切換 Windows 電源計畫；
//! 2. 絕不修改螢幕亮度與螢幕更新率；
//! 3. 任何系統修改必先落盤 `%LOCALAPPDATA%\VeynticSmooth\smartpower-undo.json`（Write-Ahead Undo），
//!    改後回讀驗證、還原前核對現值、啟動殘留自動復原、退出必呼叫 `restore_all()`。

pub mod audio_guard;
pub mod epp;
pub mod throttle;
pub mod undo;

pub use epp::EppProfile;
pub use throttle::{check_process_protection, ProcessCheckContext, ProtectionReason};
pub use undo::{UndoKind, UndoRecord, UndoStore};

use epp::{
    compute_auto_epp_target, compute_manual_epp_target, format_guid, get_active_scheme, parse_guid,
    query_power_line, read_epp, write_epp_and_verify, CpuSampler, EppPolicyState,
};
use std::path::PathBuf;
use std::time::Instant;
use throttle::{restore_priority_record, sync_background_priorities};
use undo::default_undo_path;

/// SmartPower 執行期狀態快照（供主面板 UI 顯示）
#[derive(Debug, Clone, PartialEq)]
pub struct SmartPowerStatus {
    pub profile: EppProfile,
    pub auto_epp_enabled: bool,
    pub auto_bg_throttle_enabled: bool,
    pub current_epp: Option<u32>,
    pub on_ac: Option<bool>,
    pub lowered_process_count: usize,
    pub active_undo_count: usize,
    pub recovered_stale_count: usize,
    pub last_message: String,
}

/// SmartPower 智慧省電主控制器
#[derive(Debug)]
pub struct SmartPowerController {
    undo: UndoStore,
    epp_policy: EppPolicyState,
    cpu_sampler: CpuSampler,
    clock_start: Instant,
    profile: EppProfile,
    pub auto_epp_enabled: bool,
    pub auto_bg_throttle_enabled: bool,
    lowered_process_count: usize,
    recovered_stale_count: usize,
    last_message: String,
}

impl Default for SmartPowerController {
    fn default() -> Self {
        Self::new()
    }
}

impl SmartPowerController {
    /// 建立控制器並自動偵測／復原上次異常退出殘留的 `smartpower-undo.json`。
    pub fn new() -> Self {
        Self::with_undo_path(default_undo_path())
    }

    /// 指定自訂 Undo 檔案路徑建立控制器（供單元測試隔離使用）。
    pub fn with_undo_path(undo_path: PathBuf) -> Self {
        let mut ctrl = Self {
            undo: UndoStore::load(undo_path),
            epp_policy: EppPolicyState::new(),
            cpu_sampler: CpuSampler::default(),
            clock_start: Instant::now(),
            profile: EppProfile::Balanced,
            auto_epp_enabled: false,
            auto_bg_throttle_enabled: false,
            lowered_process_count: 0,
            recovered_stale_count: 0,
            last_message: "智慧省電待命中（不切電源計畫、不改亮度與更新率）".to_string(),
        };

        // 啟動時若偵測到上次未還原的殘留紀錄，立即自動復原
        let stale = ctrl.undo.records().len();
        if stale > 0 {
            let _ = ctrl.restore_all();
            ctrl.recovered_stale_count = stale;
            ctrl.last_message = format!("已自動復原上次殘留的 {stale} 筆省電設定");
        }
        ctrl
    }

    /// 取得目前狀態快照
    pub fn status(&self) -> SmartPowerStatus {
        let power_line = query_power_line();
        let on_ac_bool = power_line.on_ac.unwrap_or(true);
        let current_epp = get_active_scheme().and_then(|s| read_epp(&s, on_ac_bool));
        SmartPowerStatus {
            profile: self.profile,
            auto_epp_enabled: self.auto_epp_enabled,
            auto_bg_throttle_enabled: self.auto_bg_throttle_enabled,
            current_epp,
            on_ac: power_line.on_ac,
            lowered_process_count: self.lowered_process_count,
            active_undo_count: self.undo.records().len(),
            recovered_stale_count: self.recovered_stale_count,
            last_message: self.last_message.clone(),
        }
    }

    /// 一鍵開啟／關閉自動省電（電池自動 EPP 微調 ＋ 防誤傷自動背景程序降權）
    /// 不使用 `?` 短路，確保任一邊失敗時另一邊仍能完成切換或還原，並彙整所有錯誤訊息。
    pub fn set_one_click_auto(&mut self, enabled: bool) -> Result<(), String> {
        let mut errors = Vec::new();
        if let Err(e) = self.set_auto_epp(enabled) {
            errors.push(e);
        }
        if let Err(e) = self.set_auto_bg_throttle(enabled) {
            errors.push(e);
        }
        if errors.is_empty() {
            self.last_message = if enabled {
                "已開啟一鍵自動省電（不改亮度與更新率，已保護音訊／通話／瀏覽器）".to_string()
            } else {
                "已關閉自動省電並還原系統設定".to_string()
            };
            Ok(())
        } else {
            let joined = errors.join("；");
            self.last_message = format!("部分省電切換／還原項目未完成：{joined}");
            Err(joined)
        }
    }

    /// 開啟或關閉電池低負載自動 EPP 微調
    pub fn set_auto_epp(&mut self, enabled: bool) -> Result<(), String> {
        let was_enabled = self.auto_epp_enabled;
        self.auto_epp_enabled = enabled;
        self.epp_policy.reset();
        if !enabled {
            self.restore_kind(UndoKind::Epp)?;
            self.profile = EppProfile::Balanced;
        } else if !was_enabled && self.profile != EppProfile::Balanced {
            // 由手動 EPP 模式重新切回自動電池 EPP 前，先還原手動套用的 EPP 值
            self.restore_kind(UndoKind::Epp)?;
            self.profile = EppProfile::Balanced;
        }
        Ok(())
    }

    /// 開啟或關閉一鍵自動背景程序降權（關閉時立即還原所有被降權程序）
    pub fn set_auto_bg_throttle(&mut self, enabled: bool) -> Result<(), String> {
        self.auto_bg_throttle_enabled = enabled;
        if !enabled {
            self.restore_kind(UndoKind::Priority)?;
            self.lowered_process_count = 0;
        }
        Ok(())
    }

    /// 手動切換處理器 EPP 三段模式（節能／平衡／效能），絕不切換電源計畫。
    /// 手動指定段位會與電池自動 EPP 互斥（停用 `auto_epp_enabled`），避免 1 秒後被自動輪詢覆蓋回平衡。
    pub fn set_epp_profile(&mut self, profile: EppProfile) -> Result<(), String> {
        self.auto_epp_enabled = false;
        self.epp_policy.reset();

        // 先還原先前 EPP 修改再套用新值
        self.restore_kind(UndoKind::Epp)?;

        if profile == EppProfile::Balanced {
            self.profile = EppProfile::Balanced;
            self.last_message = "已還原目前電源計畫原本 EPP（平衡）".to_string();
            return Ok(());
        }

        let scheme =
            get_active_scheme().ok_or_else(|| "無法取得目前作用中的 Windows 電源計畫".to_string())?;
        let on_ac = query_power_line().on_ac.unwrap_or(true);
        let current = read_epp(&scheme, on_ac)
            .ok_or_else(|| "無法讀取目前電源計畫的處理器 EPP 值".to_string())?;
        let target = compute_manual_epp_target(profile, current);

        if target != current {
            self.apply_epp_with_undo(&scheme, on_ac, current, target)?;
        }

        self.profile = profile;
        self.last_message = match profile {
            EppProfile::Eco => format!("EPP 節能微調（{current} → {target}，不改亮度與更新率）"),
            EppProfile::Performance => format!("EPP 效能釋放（{current} → {target}，不改亮度與更新率）"),
            EppProfile::Balanced => "已還原目前電源計畫原本 EPP".to_string(),
        };
        Ok(())
    }

    /// 定期執行省電評估（由上層按需輪詢；未啟用任何自動功能時零操作、零耗電）。
    pub fn tick(&mut self, user_protected: &[String]) {
        if !self.auto_epp_enabled && !self.auto_bg_throttle_enabled {
            return;
        }

        if self.auto_epp_enabled {
            let cpu = self.cpu_sampler.sample();
            self.evaluate_auto_epp(cpu);
        }

        if self.auto_bg_throttle_enabled {
            self.lowered_process_count = sync_background_priorities(&mut self.undo, user_protected);
        }
    }

    /// 退出、重啟或更新前安全還原所有已修改之系統狀態（EPP 與背景程序優先權）。
    pub fn restore_all(&mut self) -> Result<(), String> {
        self.auto_epp_enabled = false;
        self.auto_bg_throttle_enabled = false;
        self.epp_policy.reset();
        self.lowered_process_count = 0;

        let mut errors = Vec::new();
        if let Err(e) = self.restore_kind(UndoKind::Priority) {
            errors.push(e);
        }
        if let Err(e) = self.restore_kind(UndoKind::Epp) {
            errors.push(e);
        }

        self.profile = EppProfile::Balanced;
        if errors.is_empty() {
            self.last_message = "已安全還原所有智慧省電設定".to_string();
            Ok(())
        } else {
            let joined = errors.join("；");
            self.last_message = format!("部分還原項目未完成：{joined}");
            Err(joined)
        }
    }

    fn evaluate_auto_epp(&mut self, cpu_percent: Option<f64>) {
        let power_line = query_power_line();
        let Some(active_scheme) = get_active_scheme() else {
            return;
        };
        let active_guid_str = format_guid(&active_scheme);

        // 若使用者外部切換了電源計畫，先還原舊計畫 EPP 紀錄
        if let Some(rec) = self.undo.find(UndoKind::Epp, None) {
            let same_scheme = rec
                .target
                .split('|')
                .next()
                .map(|g| g.eq_ignore_ascii_case(&active_guid_str))
                .unwrap_or(false);
            if !same_scheme {
                let _ = self.restore_kind(UndoKind::Epp);
            }
        }

        let is_active = self.undo.has_kind(UndoKind::Epp);
        let now_sec = self.clock_start.elapsed().as_secs_f64();
        let desired = self
            .epp_policy
            .decide(now_sec, power_line.on_ac, cpu_percent, is_active);

        if is_active && !desired {
            let _ = self.restore_kind(UndoKind::Epp);
            self.profile = EppProfile::Balanced;
            self.last_message = if power_line.on_ac == Some(true) {
                "已插電 → 立即還原原本 EPP".to_string()
            } else {
                "負載升高 → 立即還原原本 EPP（冷卻 120 秒）".to_string()
            };
        } else if desired && !is_active {
            if let Some(old_epp) = read_epp(&active_scheme, false) {
                if let Some(next_epp) = compute_auto_epp_target(old_epp) {
                    if self
                        .apply_epp_with_undo(&active_scheme, false, old_epp, next_epp)
                        .is_ok()
                    {
                        self.profile = EppProfile::Eco;
                        self.last_message =
                            format!("電池低負載 60 秒 → EPP 微調（{old_epp} → {next_epp}）");
                    }
                }
            }
        }
    }

    fn apply_epp_with_undo(
        &mut self,
        scheme: &windows::core::GUID,
        on_ac: bool,
        old_epp: u32,
        new_epp: u32,
    ) -> Result<(), String> {
        let target = format!("{}|{}", format_guid(scheme), if on_ac { "AC" } else { "DC" });
        let record = UndoRecord {
            kind: UndoKind::Epp,
            target: target.clone(),
            old_value: old_epp,
            new_value: new_epp,
        };
        // Write-Ahead Undo：先落盤再寫入系統
        self.undo.push_and_persist(record)?;
        if let Err(err) = write_epp_and_verify(scheme, on_ac, new_epp) {
            let _ = self.undo.remove_and_persist(UndoKind::Epp, &target);
            return Err(err);
        }
        Ok(())
    }

    fn restore_kind(&mut self, kind: UndoKind) -> Result<(), String> {
        let to_restore: Vec<UndoRecord> = self
            .undo
            .records()
            .iter()
            .filter(|r| r.kind == kind)
            .cloned()
            .rev()
            .collect();

        let mut errors = Vec::new();
        for rec in to_restore {
            let res = match rec.kind {
                UndoKind::Epp => restore_epp_record(&rec),
                UndoKind::Priority => restore_priority_record(&rec),
            };
            match res {
                Ok(()) => {
                    let _ = self.undo.remove_and_persist(rec.kind, &rec.target);
                }
                Err(err) => errors.push(err),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("；"))
        }
    }
}

impl Drop for SmartPowerController {
    fn drop(&mut self) {
        let _ = self.restore_all();
    }
}

/// 還原單筆 EPP 紀錄：還原前先核對目前系統值是否仍等於 `new_value`，若使用者外部手動更改則不覆蓋。
fn restore_epp_record(rec: &UndoRecord) -> Result<(), String> {
    let mut parts = rec.target.split('|');
    let Some(guid_str) = parts.next() else {
        return Ok(());
    };
    let Some(scheme) = parse_guid(guid_str) else {
        return Ok(());
    };
    let on_ac = parts
        .next()
        .map(|s| s.eq_ignore_ascii_case("AC"))
        .unwrap_or(false);

    if let Some(current) = read_epp(&scheme, on_ac) {
        if current == rec.new_value {
            let _ = write_epp_and_verify(&scheme, on_ac, rec.old_value)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_recovers_stale_undo_file_automatically() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("veyntic-stale-undo-{nanos}.json"));

        // 模擬上次異常退出殘留一筆不存在的 PID 優先權紀錄
        let mut store = UndoStore::load(path.clone());
        store
            .push_and_persist(UndoRecord {
                kind: UndoKind::Priority,
                target: "999999|12345|D:\\Fake\\ghost.exe".to_string(),
                old_value: 0x20,
                new_value: 0x4000,
            })
            .unwrap();
        assert!(path.exists());

        let ctrl = SmartPowerController::with_undo_path(path.clone());
        let st = ctrl.status();
        assert_eq!(st.recovered_stale_count, 1);
        assert_eq!(st.active_undo_count, 0);
        assert!(!path.exists());
    }

    #[test]
    fn manual_epp_profile_disables_auto_epp_override() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("veyntic-manual-epp-{nanos}.json"));

        let mut ctrl = SmartPowerController::with_undo_path(path.clone());
        ctrl.set_auto_epp(true).unwrap();
        assert!(ctrl.auto_epp_enabled);

        // 手動設定為平衡（不依賴實體電源計畫）應立即停用自動 EPP，避免後續輪詢覆蓋
        ctrl.set_epp_profile(EppProfile::Balanced).unwrap();
        assert!(!ctrl.auto_epp_enabled);

        // 重新開啟自動 EPP 才交回自動控制
        ctrl.set_auto_epp(true).unwrap();
        assert!(ctrl.auto_epp_enabled);

        // 一鍵關閉應同時停用兩項自動開關
        ctrl.auto_bg_throttle_enabled = true;
        ctrl.set_one_click_auto(false).unwrap();
        assert!(!ctrl.auto_epp_enabled);
        assert!(!ctrl.auto_bg_throttle_enabled);

        let _ = std::fs::remove_file(path);
    }
}
