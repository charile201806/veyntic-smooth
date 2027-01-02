//! Veyntic Smooth 系統擴充層（`veyntic-sys`）
//! - `config`：`%LOCALAPPDATA%\VeynticSmooth\` 設定、DPAPI 金鑰與 v2 金鑰無痛遷移
//! - `window_rules`：工作列覆蓋例外軟體匹配與重疊判定
//! - `power`：SmartPower 智慧省電（EPP 微調、防誤傷自動背景降權與 Write-Ahead Undo）
//! - `updater`：相容 v2/v3 `update.json` 檢查、SHA-256 校驗與原地安全更新
//! - `toast_suppress`：非破壞性隱藏 Windows 原生右下角通知橫幅（絕不修改 `ToastEnabled`）
//! - `ai_quota`：合法本機 Antigravity 額度設定與快速手動校準模組

pub mod ai_assist;
pub mod ai_quota;
pub mod ambient_sound;
pub mod awake;
pub mod backup;
pub mod batch_rename;
pub mod config;
pub mod context_menu;
pub mod diagnostics;
pub mod inbox;
pub mod mini_widgets;
pub mod ocr;
pub mod power;
pub mod presenter_tools;
pub mod profiles;
pub mod region_capture;
pub mod screen_pin;
pub mod secret_guard;
pub mod sticky_notes;
pub mod toast_suppress;
pub mod updater;
pub mod window_layout;
pub mod window_rules;
pub mod worklog;

pub const CRATE_VERSION: &str = env!("CARGO_PKG_VERSION");
