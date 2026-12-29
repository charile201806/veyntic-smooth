//! Veyntic Smooth 網路與即時字幕擴充層（`veyntic-net`）
//! - `transfer`：Web Drop（手機掃碼免裝 App 雙向快傳、本機 QR Code）與 LocalSend v2 區網互傳
//! - `translate`：WASAPI Loopback 音訊擷取、Gemini Live Translate 雙向 WebSocket 與原生雙語懸浮字幕視窗

pub mod transfer;
pub mod translate;

pub use transfer::{
    encode_qr, sanitize_relative_path, LanPeer, PendingTransferRequest, QrMatrix, TransferConfig,
    TransferManager, TransferSnapshot, WebDropServer, WebShareItem, WebShareKind,
};
pub use translate::{
    LiveTranslateController, SubtitleSnapshot, TranslateConfig, DEFAULT_MODEL_ID,
    SUPPORTED_LANGUAGES,
};

pub const CRATE_VERSION: &str = env!("CARGO_PKG_VERSION");
