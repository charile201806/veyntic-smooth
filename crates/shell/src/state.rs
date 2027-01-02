//! Everything the interface can show, and everything it can ask for.
use smooth_compose::Bitmap;
use smooth_core::agents::{Agent, Phase};
use smooth_core::color::{Color, Palette};
use smooth_core::config::{Agents, AppsOn, Config, DateShows, Hide, Island};
use smooth_core::date::{minutes, Date};
use smooth_core::edit::TextBox;
use smooth_core::feeds::{Town, Weather};
use smooth_core::habits::Habits;
use smooth_core::i18n::tr;
use smooth_core::ics::Event;
use smooth_core::release::{Release, Version};
use smooth_core::stash::{Sort, Stash};
use smooth_core::store::{OwnEvent, ScreenTime, Todo};
use smooth_core::tasks::{Aside, Task};
use smooth_core::usage::Plan;
use smooth_platform as os;
use smooth_platform::image::Pixels;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Something that can be shown in a piece of glass.
#[derive(Clone, Debug, PartialEq)]
pub enum What {
    Island(Island),
    Home,
    Start,
    Code,
    /// What was copied, to choose from.
    Clips,
    /// #1 全域懸浮指令面板（Alt+Space）
    Palette,
    /// The screenshot that was just taken.
    Shot,
    /// A new version, and what is new in it.
    Update,
    Switcher,
    Quick(Quick),
    Widget(Island),
    Weather,
    /// The windows of one app.
    Windows(String),
    /// One of them, taken from there by the pointer.
    Carried(isize),
    Menu(Menu),
    Tip(String),
    Settings(Page),
    Welcome(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quick {
    Main,
    Tray,
    Wifi,
    Bluetooth,
    Vpn,
    Sound,
    Power,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Menu {
    App(String),
    StartApp(String),
    /// Asks first: many uninstallers do not.
    Uninstall(String),
    File(String),
    Bar,
    Power,
    /// The languages to choose from.
    Language,
    /// The screens to change the settings for.
    Screens,
    /// The ways to show the date.
    Date,
    /// The layouts of the keyboard to choose from.
    Keyboard,
    Stash(u64),
    /// A program that may have nothing but its icon in the notification area.
    Tray(Option<u32>, String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    General,
    Look,
    Bar,
    /// What the islands are and show.
    Islands,
    /// Their icons on the bar, their windows and the switching between them.
    Apps,
    Home,
    Quick,
    Search,
    Alerts,
    Keys,
    Ai,
    Feeds,
    Privacy,
    /// Veyntic 擴充功能與視窗例外規則設定。
    Veyntic,
    /// #47 互動使用說明、快捷鍵速查表與唯讀診斷中心。
    Help,
    About,
}
impl Page {
    pub const ALL: [Page; 16] = [
        Page::General,
        Page::Look,
        Page::Bar,
        Page::Islands,
        Page::Apps,
        Page::Home,
        Page::Quick,
        Page::Search,
        Page::Alerts,
        Page::Keys,
        Page::Ai,
        Page::Feeds,
        Page::Privacy,
        Page::Veyntic,
        Page::Help,
        Page::About,
    ];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Stash,
    Todo,
    Notes,
    /// 跨裝置快傳、智慧省電、即時字幕與更新工具分頁。
    Tools,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Field {
    Search,
    Todo,
    Agenda,
    Timer,
    WifiPassword,
    Town,
    Github,
    Calendar,
    /// A file or address with limits.
    Limits,
    Name,
    Font,
    Filter,
    /// The search in what was copied.
    Clips,
    /// The search in the settings.
    Find,
    /// Gemini API Key 遮罩輸入欄（僅透過 DPAPI 加密保存）。
    GeminiApiKey,
    /// Gemini Live 模型 ID。
    GeminiModel,
    /// 手動新增不覆蓋例外軟體執行檔名。
    NonOverlayExe,
    /// 手動新增智慧省電自訂保護名單執行檔名。
    PowerProtectExe,
    /// 跨裝置快傳區網顯示名稱。
    TransferAlias,
    /// 跨裝置快傳原地輸入欲傳送的文字或網址。
    TransferText,
    /// #1 全域懸浮指令面板搜尋輸入欄。
    Palette,
    /// #28 快速收件匣筆記輸入欄。
    InboxNote,
    /// #25 剪貼簿自訂忽略來源程式輸入欄。
    ClipIgnoreExe,
    /// #48 新增／儲存工作列配置檔名稱輸入欄。
    ProfileName,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Slide {
    Volume,
    Brightness(isize),
    App(String),
    Seek,
    Tint,
    IconSize,
    Distance,
    Size,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Session {
    Lock,
    Sleep,
    Hibernate,
    SignOut,
    Restart,
    ShutDown,
}

/// A change to the settings.
pub type Change = Rc<dyn Fn(&mut Config)>;

/// Which programs of Claude tell its limits. Claude Code has to be connected; the app is read as well then.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Claude {
    Off,
    App,
    Code,
}

/// 智慧省電處理器 EPP 三段預設。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EppPreset {
    Eco,
    #[default]
    Balanced,
    Performance,
}

/// 例外軟體命中時的工作列退讓模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NonOverlayModeUi {
    /// 平滑滑出螢幕底緣隱藏，留 3px 感應帶（預設）。
    #[default]
    AutoHideSlideOut,
    /// 暫時解除置頂並退至該視窗 Z-order 後方（選配）。
    BehindWindow,
}

/// 區網 LocalSend 線上裝置資訊（供工具分頁顯示）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransferPeerUi {
    pub id: String,
    pub alias: String,
    pub ip: String,
    pub port: u16,
}

/// 暫存檔生命週期守衛：在背景 LocalSend 傳送與 UI 引用皆結束後才自動刪除暫存檔。
#[derive(Debug)]
pub struct TempFileDrop {
    pub path: std::path::PathBuf,
}
impl Drop for TempFileDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[derive(Clone, Debug)]
pub struct TempFileGuard(pub std::sync::Arc<TempFileDrop>);
impl TempFileGuard {
    pub fn new(path: std::path::PathBuf) -> Self {
        Self(std::sync::Arc::new(TempFileDrop { path }))
    }
}
impl PartialEq for TempFileGuard {
    fn eq(&self, other: &Self) -> bool {
        self.0.path == other.0.path
    }
}

/// 跨裝置快傳「先選內容、再選裝置」的待傳送項目。
#[derive(Clone, Debug, PartialEq)]
pub enum StagedTransferUi {
    /// 已選取的本機檔案或照片
    File { path: String, label: String, is_photo: bool, web_share_id: Option<String> },
    /// 已輸入或從剪貼簿讀取的文字／網址
    Text { text: String, web_share_id: Option<String> },
    /// 已從剪貼簿擷取的 PNG 截圖暫存檔（採引用計數防背景傳送 Use-After-Delete）
    ClipboardImage { temp_file: TempFileGuard, label: String, web_share_id: Option<String> },
}

/// 待確認的 LocalSend 收檔請求。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IncomingTransferUi {
    pub session_id: String,
    pub sender: String,
    pub summary: String,
}

/// 主面板工具分頁與擴充設定的統一動作列舉。
#[derive(Clone, Debug, PartialEq)]
pub enum ExtAct {
    ToggleTransfer,
    ToggleTransferQr,
    ToggleTransferPeers,
    CopyTransferUrl,
    OpenReceiveFolder,
    PickReceiveFolder,
    SendFileToPeer(String),
    SendTextToPeer(String),
    AcceptIncoming(String),
    RejectIncoming(String),
    ToggleSmartPower,
    RestoreSmartPower,
    SetEppPreset(EppPreset),
    ToggleBgThrottle,
    RemoveProtectedExe(String),
    ToggleTranslate,
    SetTranslateLang(String),
    ToggleTranslatePos,
    ResetTranslatePos,
    ToggleTranslateKeyBox,
    ClearApiKey,
    CheckUpdate,
    ApplyUpdate,
    ToggleAutoUpdate,
    RollbackToV2,
    ToggleNonOverlayExe(String),
    RemoveNonOverlayExe(String),
    SetNonOverlayMode(NonOverlayModeUi),
    RefreshOpenWindows,
    TogglePillLockHeight,
    // v3.7.0 新增動作
    ToggleTransferTextBox,
    ToggleTransferHeicToJpg,
    ShareTransferFile,
    ShareTransferPhoto,
    ShareClipboardContent,
    ToggleSuppressNativeToast,
    ToggleMusicLyrics,
    ToggleAntigravityQuota,
    CalibrateAntigravity(u32),
    OpenAntigravityQuotaFile,
    // v3.8.1 兩步驟快傳（先選內容、再選裝置）
    SendStagedToPeer(String),
    ClearStagedTransfer,
    NextTransferPeersPage,
    // === 29 項新功能擴充動作 ===
    OpenPalette,
    TogglePaletteEnabled,
    ToggleBarWheelVolume,
    ToggleHotCorners,
    ToggleWebRemote,
    ToggleExplorerContextMenu,
    CycleTransferIp,
    CycleTransferAutoAction,
    ToggleCompressClipboardPng,
    ClearTransferHistory,
    ToggleClipSecretGuard,
    ToggleClipSecretAutoClear,
    RemoveClipIgnoreExe(String),
    ToggleTranslateMicMix,
    StepTranslateFontSize(i32),
    StepTranslateOpacity(i32),
    ToggleTranslateShowOriginal,
    ExportTranscript(bool), // true = .srt, false = .md
    ToggleMeetingJoinCapsule,
    ToggleEyeCare,
    StepEyeCareInterval(i32),
    ToggleAutoProfileSwitch,
    SaveProfileNow,
    LoadProfile(String),
    DeleteProfile(String),
    ToggleAwake(Option<u64>), // Some(mins) or None
    SnapFrontWindow(u8),
    ToggleFrontTopmost,
    CycleFrontOpacity,
    ThrowFrontMonitor(i32),
    UndoSnap,
    CaptureLayout,
    RestoreLayout(String),
    ScreenPinCapture,
    ScreenOcrCapture,
    OpenPixelRuler,
    CycleColorFormat,
    NewStickyNote,
    QuickImageCleanJpg,
    QuickImageMergePdf,
    ShelfAddPick,
    ShelfRemove(usize),
    ShelfClear,
    ShelfDragOut,
    ShelfSendAllToTransfer,
    RefreshDiagnostics,
    CopyDiagnostics,
    AppendInboxNote(String),
    // #23/#24 剪貼簿文字轉換與順序貼上佇列
    StashTransform(u64, smooth_core::text_ops::TextTransform),
    PasteQueueAdd(u64),
    PasteQueueNext,
    PasteQueueClear,
    // === v3.9.0 全方位擴充動作（38 項＋接線補完）===
    BindProfileToTopology(String, bool),
    StartQuickReminder(u64, String),
    ToggleTodoSubtask(usize, usize),
    CycleTodoRepeat(usize),
    ToggleWorklog,
    ToggleMeetingPreAlert,
    MergeRecentClips,
    ShelfBatchRenamePrefix,
    ShelfUndoRename,
    ToggleBossKey,
    JumpCursorNextMonitor,
    ToggleAppMonitorRules,
    ToggleMiniMediaCorner,
    CycleAudioOutput,
    ToggleMicIndicator,
    ToggleMicMute,
    ToggleTimerCorner,
    ToggleSpotlight,
    StartScreenAnnotate,
    CycleAmbientSound,
    ToggleHeadsetLowBatteryAlert,
    ToggleTransferAutoClassify,
    TogglePinPeer(String),
    ToggleTransferSound,
    ComputeFileHash,
    QuickImageCompressKb(u32),
    QuickImageGrid3x3,
    PinQrFromText(String),
    PinQrFromClipboard,
    ToggleNetworkDropAlert,
    RunLatencyCheck,
    FetchPublicIpOnce,
    ExportThemeJson,
    ImportThemeJson,
    ToggleAutoThemeSchedule,
    StepAutoThemeHour(bool, i32),
    ToggleLowBatterySaver,
    PickCustomPillBadge,
    ClearCustomPillBadge,
    UndoConfigChange,
    ToggleTwHolidayCapsule,
    TogglePowerChangeToast,
    ExportBackupBundle,
    ImportBackupBundle,
    ToggleClipAiAssist,
    StashAiAssist(u64, bool),
    ScreenOcrTableCapture(bool),
    ExportTodayWorklog,
    // 仿原生搜尋：最近搜尋互動動作
    FillSearchQuery(String),
    RemoveRecentSearch(String),
    ClearRecentSearches,
}

/// Veyntic 擴充功能的介面狀態快照。
#[derive(Clone, Debug)]
pub struct ExtState {
    // 跨裝置快傳
    pub transfer_running: bool,
    pub transfer_url: String,
    pub transfer_pin: String,
    /// QR Code 點陣：(邊長 size, size*size 布林矩陣，true 為深色格)。
    pub transfer_qr: Option<(usize, Vec<bool>)>,
    pub transfer_qr_open: bool,
    pub transfer_peers: Vec<TransferPeerUi>,
    pub transfer_peers_open: bool,
    pub transfer_peers_page: usize,
    pub transfer_text_open: bool,
    pub transfer_receive_dir: String,
    pub transfer_alias: String,
    pub transfer_convert_heic_to_jpg: bool,
    pub transfer_status: String,
    pub staged_transfer: Option<StagedTransferUi>,
    pub pending_incoming: Option<IncomingTransferUi>,
    // 智慧省電
    pub power_auto_enabled: bool,
    pub power_epp_mode: EppPreset,
    pub power_epp_value: Option<u8>,
    pub power_bg_throttle: bool,
    pub power_throttled_count: usize,
    pub power_protected_exes: Vec<String>,
    pub power_status: String,
    // 即時字幕（Gemini Live）
    pub translate_running: bool,
    pub translate_target_lang: String,
    pub translate_model: String,
    pub translate_adjusting_pos: bool,
    pub translate_has_api_key: bool,
    pub translate_key_open: bool,
    pub translate_status: String,
    // 工作列不覆蓋例外規則
    pub non_overlay_rules: Vec<String>,
    pub non_overlay_mode: NonOverlayModeUi,
    pub running_window_exes: Vec<(String, String)>,
    // 版本更新（相容 v2/v3 雙軌 update.json）
    pub update_checking: bool,
    pub update_downloading: bool,
    pub update_available_ver: Option<String>,
    pub update_notes: String,
    pub update_auto_check: bool,
    pub update_status: String,
    pub update_download_url: Option<String>,
    pub update_sha256: Option<String>,
    // v3.7.0 新增狀態
    pub suppress_windows_toast_banners: bool,
    pub music_lyrics_enabled: bool,
    pub current_lyric_line: String,
    pub show_antigravity_quota: bool,
    pub antigravity_used_pct: u32,
    pub antigravity_cli_version: Option<String>,
    // === 29 項新功能介面狀態 ===
    pub command_palette_enabled: bool,
    pub bar_wheel_volume_enabled: bool,
    pub hot_corners_enabled: bool,
    pub web_remote_enabled: bool,
    pub explorer_context_menu_enabled: bool,
    pub transfer_auto_action: u8, // 0=None, 1=OpenFolder, 2=CopyPath
    pub transfer_compress_clipboard_png: bool,
    pub transfer_available_ips: Vec<(String, String)>,
    pub transfer_history: Vec<(String, String, String, String)>, // (ts, dir, label, target)
    pub clipboard_secret_guard_enabled: bool,
    pub clipboard_secret_auto_clear: bool,
    pub clipboard_ignore_exes: Vec<String>,
    pub translate_mic_mix_enabled: bool,
    pub translate_font_size: u16,
    pub translate_bg_opacity: u8,
    pub translate_show_original: bool,
    pub translate_transcript_count: usize,
    pub meeting_join_capsule_enabled: bool,
    pub eye_care_enabled: bool,
    pub eye_care_interval_mins: u32,
    pub auto_profile_switch_enabled: bool,
    pub saved_profiles: Vec<String>,
    pub saved_layouts: Vec<String>,
    pub awake_active: bool,
    pub awake_remaining_label: String,
    pub picker_color_format: u8, // 0=HEX, 1=RGB, 2=HSL, 3=OKLCH
    pub shelf_files: Vec<String>,
    pub paste_queue: std::collections::VecDeque<u64>,
    pub diagnostics_report: String,
    // === v3.9.0 介面狀態 ===
    pub active_profile_name: String,
    pub profile_single_screen: String,
    pub profile_multi_screen: String,
    pub clipboard_ai_assist_enabled: bool,
    pub worklog_enabled: bool,
    pub meeting_pre_alert_enabled: bool,
    pub recent_multi_copy_count: usize,
    pub last_rename_undo_available: bool,
    pub boss_hidden_active: bool,
    pub app_monitor_rules_enabled: bool,
    pub mini_media_corner_enabled: bool,
    pub mic_indicator_enabled: bool,
    pub timer_corner_enabled: bool,
    pub spotlight_active: bool,
    pub ambient_preset: u8,
    pub headset_low_battery_alert_enabled: bool,
    pub transfer_auto_classify_ext: bool,
    pub transfer_sound_enabled: bool,
    pub pinned_transfer_peers: Vec<String>,
    pub network_drop_alert_enabled: bool,
    pub latency_report: String,
    pub public_ip_report: String,
    pub auto_theme_schedule_enabled: bool,
    pub auto_theme_light_hour: u8,
    pub auto_theme_dark_hour: u8,
    pub low_battery_saver_enabled: bool,
    pub custom_pill_badge_path: Option<String>,
    pub config_undo_count: usize,
    pub tw_holiday_capsule_enabled: bool,
    pub tw_holiday_label: String,
    pub power_change_toast_enabled: bool,
    pub timer_reminder_label: Option<String>,
}

impl Default for ExtState {
    fn default() -> Self {
        Self {
            transfer_running: false,
            transfer_url: String::new(),
            transfer_pin: String::new(),
            transfer_qr: None,
            transfer_qr_open: false,
            transfer_peers: vec![],
            transfer_peers_open: false,
            transfer_peers_page: 0,
            transfer_text_open: false,
            transfer_receive_dir: String::new(),
            transfer_alias: veyntic_ext::transfer::default_device_name(),
            transfer_convert_heic_to_jpg: true,
            transfer_status: "未啟動（待機零耗能）".into(),
            staged_transfer: None,
            pending_incoming: None,
            power_auto_enabled: false,
            power_epp_mode: EppPreset::Balanced,
            power_epp_value: None,
            power_bg_throttle: false,
            power_throttled_count: 0,
            power_protected_exes: vec![],
            power_status: "不改亮度與更新率，退出自動還原".into(),
            translate_running: false,
            translate_target_lang: "zh-TW".into(),
            translate_model: "models/gemini-4-live-translate".into(),
            translate_adjusting_pos: false,
            translate_has_api_key: false,
            translate_key_open: false,
            translate_status: "待機中".into(),
            non_overlay_rules: vec![],
            non_overlay_mode: NonOverlayModeUi::AutoHideSlideOut,
            running_window_exes: vec![],
            update_checking: false,
            update_downloading: false,
            update_available_ver: None,
            update_notes: String::new(),
            update_auto_check: true,
            update_status: format!("v{} 已是最新", veyntic_ext::EXT_VERSION),
            update_download_url: None,
            update_sha256: None,
            suppress_windows_toast_banners: false,
            music_lyrics_enabled: true,
            current_lyric_line: String::new(),
            show_antigravity_quota: true,
            antigravity_used_pct: 0,
            antigravity_cli_version: None,
            command_palette_enabled: true,
            bar_wheel_volume_enabled: true,
            hot_corners_enabled: false,
            web_remote_enabled: false,
            explorer_context_menu_enabled: false,
            transfer_auto_action: 0,
            transfer_compress_clipboard_png: true,
            transfer_available_ips: vec![],
            transfer_history: vec![],
            clipboard_secret_guard_enabled: true,
            clipboard_secret_auto_clear: false,
            clipboard_ignore_exes: vec![],
            translate_mic_mix_enabled: false,
            translate_font_size: 22,
            translate_bg_opacity: 205,
            translate_show_original: true,
            translate_transcript_count: 0,
            meeting_join_capsule_enabled: true,
            eye_care_enabled: false,
            eye_care_interval_mins: 20,
            auto_profile_switch_enabled: false,
            saved_profiles: vec![],
            saved_layouts: vec![],
            awake_active: false,
            awake_remaining_label: String::new(),
            picker_color_format: 0,
            shelf_files: vec![],
            paste_queue: std::collections::VecDeque::new(),
            diagnostics_report: String::new(),
            active_profile_name: String::new(),
            profile_single_screen: String::new(),
            profile_multi_screen: String::new(),
            clipboard_ai_assist_enabled: true,
            worklog_enabled: false,
            meeting_pre_alert_enabled: true,
            recent_multi_copy_count: 0,
            last_rename_undo_available: false,
            boss_hidden_active: false,
            app_monitor_rules_enabled: false,
            mini_media_corner_enabled: false,
            mic_indicator_enabled: false,
            timer_corner_enabled: false,
            spotlight_active: false,
            ambient_preset: 0,
            headset_low_battery_alert_enabled: true,
            transfer_auto_classify_ext: false,
            transfer_sound_enabled: false,
            pinned_transfer_peers: vec![],
            network_drop_alert_enabled: false,
            latency_report: String::new(),
            public_ip_report: String::new(),
            auto_theme_schedule_enabled: false,
            auto_theme_light_hour: 7,
            auto_theme_dark_hour: 19,
            low_battery_saver_enabled: false,
            custom_pill_badge_path: None,
            config_undo_count: 0,
            tw_holiday_capsule_enabled: false,
            tw_holiday_label: String::new(),
            power_change_toast_enabled: true,
            timer_reminder_label: None,
        }
    }
}

impl ExtState {
    /// 是否有任一擴充背景服務正在運行（供主面板「工具」分頁顯示藍色狀態圓點）。
    pub fn any_running(&self) -> bool {
        self.transfer_running || self.power_auto_enabled || self.power_bg_throttle || self.translate_running
    }
}

/// What happens when something is clicked.
#[derive(Clone)]
pub enum Act {
    None,
    Open(What),
    Toggle(What),
    Close,
    App(String),
    Windows(String),
    Launch(String),
    Admin(String),
    NewWindow(String),
    Pin(String),
    Unpin(String),
    StartPin(String, bool),
    Uninstall(String),
    HideApp(String),
    ChooseIcon(String),
    ResetIcon(String),
    CloseApp(String),
    EndTask(String),
    EndProcess(u32),
    Window(isize),
    ShowDesktop,
    CloseWindow(isize),
    Media(os::media::Cmd),
    Timer(i64),
    Focus,
    TimerPause,
    TimerStop,
    Tab(Tab),
    /// Change the settings for this screen, or for all.
    Only(Option<String>),
    /// Copy it and put it where the user was writing.
    Paste(u64),
    StashCopy(u64),
    StashPin(u64),
    StashDelete(u64),
    StashClear,
    Sort(Sort),
    /// Draw on a picture.
    Edit(String),
    TodoDone(usize),
    TodoDelete(usize),
    NoteOpen(u32),
    /// Show a thread of T3 Code.
    Agent(String),
    NoteDismiss(u32),
    NotesClear,
    CopyCode,
    Day(Date),
    Month,
    EventDelete(usize),
    Field(Field),
    Submit(Field),
    Slide(Slide),
    Result(usize),
    Session(Session),
    Wifi(bool),
    RefreshWifi,
    Bluetooth(bool),
    Airplane(bool),
    Hotspot(bool),
    /// Connect a VPN, or let it go.
    Vpn(String, bool),
    Night(bool),
    /// Windows and the apps, not our own theme.
    AllDark(bool),
    /// Connect a paired device, or let it go.
    Device(u128, bool),
    Connect(String, bool),
    /// Shows what can be done with the network in use, or hides it.
    Network(String),
    Disconnect,
    /// Shows the password that is being typed, or hides it again.
    ShowPassword,
    /// Asks whether to forget this network, or stops asking.
    AskForget(Option<String>),
    Forget(String),
    Output(String),
    Mixer,
    Mute,
    MuteApp(String, bool),
    /// Mute all microphones, or none.
    Quiet(bool),
    /// Type with this layout.
    Keyboard(isize),
    Mode(os::power::Mode),
    Plan(u128),
    Tray(usize),
    TrayMenu(usize),
    Wallpaper(String),
    ScreenDay(i64),
    Url(String),
    Reveal(String),
    Copy(String),
    Town(Town),
    Set(Change),
    Autostart(bool),
    /// Copy this program to the user's programs and go on from there.
    Install,
    /// Write the settings into a file of the user's choice, or take them from one.
    KeepSettings,
    LoadSettings,
    Claude(Claude),
    /// Ask for a new version now.
    #[allow(dead_code)]
    LookForUpdate,
    Update,
    ColorPicker,
    /// Veyntic 擴充功能操作。
    Ext(ExtAct),
    Quit,
    RestartExplorer,
}

#[derive(Clone, Debug, PartialEq)]
pub enum IconRef {
    Glyph(char),
    App(String),
    File(String),
}

#[derive(Clone)]
pub struct Hit {
    pub title: String,
    pub sub: String,
    pub icon: IconRef,
    pub act: Act,
    pub kind: &'static str,
    /// Further things to do: glyph, name, action.
    pub more: Vec<(char, &'static str, Act)>,
    pub score: i32,
}

#[derive(Clone, Debug)]
pub struct Timer {
    pub total: i64,
    pub ends: Instant,
    pub paused: Option<Duration>,
    pub focus: bool,
}
impl Timer {
    pub fn left(&self) -> Duration {
        self.paused.unwrap_or_else(|| self.ends.saturating_duration_since(Instant::now()))
    }
}

/// Something the pill says for a few seconds.
#[derive(Clone, Debug)]
pub struct Toast {
    pub note: os::notify::Note,
    pub until: Instant,
    /// Where a click leads.
    pub to: To,
}
#[derive(Clone, Debug, PartialEq)]
pub enum To {
    /// Whoever sent it.
    Sender,
    /// A thread of T3 Code.
    Thread(String),
    Update,
}

/// What is known about new versions.
#[derive(Clone, Debug, Default)]
pub struct Update {
    /// The newest one, which may be the one that is running.
    pub release: Option<Release>,
    pub stage: Stage,
    /// When GitHub answered last, in local time.
    pub looked: Option<i64>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Stage {
    #[default]
    Rest,
    Looking,
    Fetching(f32),
    /// In place; this copy is about to end.
    Ready,
    Failed(String),
}
impl Update {
    /// A version newer than this one.
    pub fn newer(&self) -> Option<&Release> {
        self.release.as_ref().filter(|r| r.version > Version::own())
    }
    pub fn busy(&self) -> bool {
        matches!(self.stage, Stage::Fetching(_) | Stage::Ready)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Code {
    pub digits: String,
    pub from: String,
    pub copied: bool,
    pub until: Instant,
}

/// A screenshot the pill has on offer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    pub id: u64,
    pub until: Instant,
    /// Its picture is still on the way there.
    pub away: bool,
}

/// What the pill is showing while closed; the first that applies.
#[derive(Clone, Debug, PartialEq)]
pub enum Pill {
    /// Agents that wait or work, when there is nothing else to tell.
    Agents,
    Volume,
    /// The language the keyboard has changed to.
    Keyboard,
    Toast,
    Shot,
    Code,
    Timer,
    Media,
    /// When it starts, and its title.
    Next(i64, String),
    Idle,
}

pub struct State {
    pub cfg: Config,
    pub look: os::util::SystemLook,
    pub pal: Palette,
    /// Taken from the wallpaper.
    pub accent: Color,
    /// Local time in seconds.
    pub now: i64,
    pub user: String,

    pub apps: Vec<os::apps::App>,
    pub wins: Vec<os::wins::Win>,
    /// Window → app id.
    pub owner: HashMap<isize, String>,
    /// Apps with windows that ask to be left out, and why. Those that are shown all the same are among them.
    pub left_out: Vec<(String, Aside)>,
    pub names: HashMap<String, String>,
    pub active: isize,
    pub attention: HashSet<isize>,
    pub tasks: Vec<Task>,
    pub order: Vec<String>,
    pub taskbar_pins: Vec<String>,
    /// The same pins as Windows keeps them.
    pub shortcuts: Vec<smooth_core::tasks::Shortcut>,
    pub icons: RefCell<HashMap<String, Option<Rc<Bitmap>>>>,
    pub wanted: RefCell<HashSet<String>>,

    pub track: Option<os::media::Track>,
    pub players: Vec<os::media::Player>,
    pub cover: Option<(Arc<Pixels>, Rc<Bitmap>, Option<Color>)>,
    pub levels: [f32; os::audio::BANDS],
    pub sound: os::audio::Sound,
    pub mixer: bool,
    pub net: os::net::Net,
    pub battery: Option<os::power::Battery>,
    pub can_hibernate: bool,
    pub screens: Vec<os::power::Screen>,
    pub mode: Option<os::power::Mode>,
    /// Whether Windows and the apps are dark.
    pub all_dark: bool,
    /// Whether night light is on, if we can tell.
    pub night: Option<bool>,
    pub plans: Vec<os::power::Plan>,
    pub in_use: os::privacy::InUse,
    /// What the keyboard types; without any layouts while nobody wants to know.
    pub keyboard: os::keyboard::Now,
    pub keyboard_until: Option<Instant>,

    pub stats: os::stats::Stats,
    pub cpu: VecDeque<f32>,
    pub traffic: VecDeque<(f32, f32)>,
    pub top: Vec<os::stats::Process>,

    pub notes: Vec<os::notify::Note>,
    pub notes_denied: bool,
    pub toast: Option<Toast>,
    /// The threads of T3 Code, once they are known.
    pub agents: Option<Vec<Agent>>,
    pub code: Option<Code>,
    pub shot: Option<Shot>,
    pub volume_until: Option<Instant>,
    /// A new song, or one that was stopped or went on, is shown until then.
    pub song_until: Option<Instant>,
    pub tray: Vec<os::tray::Icon>,

    pub weather: Option<Weather>,
    pub towns: Vec<Town>,
    pub events: Vec<Event>,
    pub own: Vec<OwnEvent>,
    pub todos: Vec<Todo>,
    pub stash: Stash,
    pub screen: ScreenTime,
    pub habits: Habits,
    pub accounts: Vec<Plan>,
    pub found: crate::jobs::Found,
    pub github: Vec<(Date, u8, u32)>,
    pub update: Update,
    /// A small picture of the desktop of each screen.
    pub desktops: std::collections::HashMap<isize, Rc<Bitmap>>,
    pub wallpapers: Vec<String>,
    pub recent: Vec<(String, String)>,
    pub timer: Option<Timer>,

    // The interface itself.
    pub tab: Tab,
    pub day: Date,
    pub month: bool,
    pub drafts: BTreeMap<Field, TextBox>,
    pub field: Option<Field>,
    pub results: Vec<Hit>,
    /// What the list of copied things shows, and which part of them.
    pub clips: Vec<u64>,
    pub sort: Sort,
    /// Which of them, in search, in that list and in the switcher.
    pub selected: usize,
    pub screen_day: i64,
    /// The network whose password is asked for.
    pub wifi_ask: Option<String>,
    /// Whether that password can be read while it is typed.
    pub wifi_show: bool,
    /// The network in use, when it was clicked.
    pub wifi_open: Option<String>,
    /// The network that is forgotten if somebody says yes.
    pub wifi_forget: Option<String>,
    pub switch: Vec<isize>,
    pub monitor: isize,
    /// The main one of the screens with a bar.
    pub main: isize,
    /// All screens with a bar.
    pub bars: Vec<isize>,
    /// All that are connected, the main one first, with a bar or without.
    pub displays: Vec<Display>,
    /// The one the settings are changed for, if not for all of them.
    pub only: Option<String>,
    /// Where the slider for the size is, until everything is that large.
    pub size: Option<f32>,
    pub claude_ready: bool,
    pub autostart: bool,
    /// This is the copy that `--install` made.
    pub installed: bool,
    /// How far the settings were moved from the middle of the screen.
    pub settings_at: (f32, f32),
    /// Veyntic 擴充功能（快傳、智慧省電、即時字幕、例外規則、更新）介面狀態。
    pub ext: ExtState,
}

/// A screen, as the settings list it.
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub monitor: isize,
    /// Stays the same when the computer or the screen starts again.
    pub key: String,
    pub name: String,
}
impl Display {
    /// Two of the same make get a number, from left to right.
    pub fn list(all: &[os::util::Monitor], names: &HashMap<String, os::util::MonitorName>) -> Vec<Display> {
        let name = |m: &os::util::Monitor| match names.get(&m.name) {
            Some(n) if !n.label.is_empty() => n.label.clone(),
            _ => tr("Screen {}").replace("{}", m.name.trim_start_matches(|c: char| !c.is_ascii_digit())),
        };
        let path = |m: &os::util::Monitor| names.get(&m.name).map(|n| &n.path);
        let display = |m: &os::util::Monitor| {
            let label = name(m);
            let same = || all.iter().filter(|o| name(o) == label);
            let before = same().filter(|o| (o.x, o.y) < (m.x, m.y)).count();
            Display {
                monitor: m.id,
                // Some virtual screens share one path. Their names in Windows are different.
                key: path(m).filter(|p| all.iter().filter(|o| path(o) == Some(*p)).count() == 1).unwrap_or(&m.name).clone(),
                name: if same().count() > 1 { format!("{label} ({})", before + 1) } else { label },
            }
        };
        all.iter().map(display).collect()
    }
}

impl State {
    pub fn new(cfg: Config, look: os::util::SystemLook) -> State {
        let accent = smooth_core::color::rgb(0x7aa2f7);
        let now = os::util::local_now();
        State {
            pal: Palette::new(true, accent, cfg.look.tint),
            cfg,
            look,
            accent,
            now,
            user: String::new(),
            apps: vec![],
            wins: vec![],
            owner: Default::default(),
            left_out: vec![],
            names: Default::default(),
            active: 0,
            attention: Default::default(),
            agents: None,
            tasks: vec![],
            order: vec![],
            taskbar_pins: vec![],
            shortcuts: vec![],
            icons: Default::default(),
            wanted: Default::default(),
            track: None,
            players: vec![],
            cover: None,
            levels: Default::default(),
            sound: Default::default(),
            mixer: false,
            net: Default::default(),
            battery: None,
            can_hibernate: false,
            screens: vec![],
            mode: None,
            all_dark: false,
            night: None,
            plans: vec![],
            in_use: Default::default(),
            keyboard: Default::default(),
            keyboard_until: None,
            stats: Default::default(),
            cpu: Default::default(),
            traffic: Default::default(),
            top: vec![],
            notes: vec![],
            notes_denied: false,
            toast: None,
            code: None,
            shot: None,
            volume_until: None,
            song_until: None,
            tray: vec![],
            weather: None,
            towns: vec![],
            events: vec![],
            own: vec![],
            todos: vec![],
            stash: Default::default(),
            screen: Default::default(),
            habits: Default::default(),
            accounts: vec![],
            found: Default::default(),
            github: vec![],
            update: Update::default(),
            desktops: Default::default(),
            wallpapers: vec![],
            recent: vec![],
            timer: None,
            tab: Tab::Stash,
            day: Date::of(now),
            month: false,
            drafts: Default::default(),
            field: None,
            results: vec![],
            clips: vec![],
            sort: Sort::All,
            selected: 0,
            screen_day: 0,
            wifi_ask: None,
            wifi_show: false,
            wifi_open: None,
            wifi_forget: None,
            switch: vec![],
            monitor: 0,
            main: 0,
            bars: vec![],
            displays: vec![],
            only: None,
            size: None,
            claude_ready: false,
            autostart: false,
            installed: false,
            settings_at: (0.0, 0.0),
            ext: ExtState::default(),
        }
    }
    pub fn today(&self) -> Date {
        Date::of(self.now)
    }
    pub fn h24(&self) -> bool {
        use smooth_core::config::Clock;
        match self.cfg.general.clock {
            Clock::Auto => self.look.h24,
            Clock::H24 => true,
            Clock::H12 => false,
        }
    }
    pub fn clock(&self, minutes: i64) -> String {
        smooth_core::date::clock(minutes, self.h24())
    }
    /// Whether dots stand for what is typed here.
    pub fn masked(&self, f: Field) -> bool {
        (f == Field::WifiPassword && !self.wifi_show) || f == Field::GeminiApiKey
    }
    /// The time at `secs` as the bar shows it.
    pub fn bar_clock(&self, secs: i64) -> String {
        if self.cfg.status.seconds {
            smooth_core::date::clock_seconds(secs, self.h24())
        } else {
            self.clock(smooth_core::date::minutes(secs))
        }
    }
    /// Today as the bar would show it.
    pub fn bar_date(&self, how: DateShows) -> String {
        let (day, d) = (self.today(), smooth_core::i18n::weekday_short(self.today().weekday()));
        match how {
            DateShows::Day => format!("{d} {}", day.d),
            DateShows::Windows => os::util::short_date(day),
            DateShows::Full => format!("{d} {}", os::util::short_date(day)),
            DateShows::Off => String::new(),
        }
    }
    pub fn draft(&self, f: Field) -> &str {
        self.drafts.get(&f).map_or("", |t| t.text.as_str())
    }
    /// Which of the listed clips to begin with: the one copied last. Those kept for good stand above
    /// it. In a search the best is always the first.
    pub fn newest(&self) -> usize {
        let kept = |id: &u64| self.stash.get(*id).is_some_and(|i| i.pinned);
        self.clips.iter().position(|id| !kept(id)).filter(|_| self.draft(Field::Clips).trim().is_empty()).unwrap_or(0)
    }
    /// The picture for an app or file, or nothing yet; a missing one is asked for.
    pub fn icon(&self, key: &str) -> Option<Rc<Bitmap>> {
        let icons = self.icons.borrow();
        match icons.get(key) {
            Some(i) => i.clone(),
            None => {
                self.wanted.borrow_mut().insert(key.to_string());
                None
            }
        }
    }
    /// The picture for an app: the one chosen for it, or its own.
    pub fn app_icon(&self, id: &str) -> Option<Rc<Bitmap>> {
        self.icon(self.cfg.bar.icons.get(id).map_or(id, |p| p))
    }
    /// The app behind a notification. Some programs send theirs under a name of their own.
    pub fn sender(&self, n: &os::notify::Note) -> String {
        let (id, name) = (&n.aumid, &n.app);
        let under = |a: &str| id.strip_prefix(a).is_some_and(|r| r.starts_with('.'));
        let app = self.apps.iter().find(|a| a.id == *id).or_else(|| self.apps.iter().filter(|a| under(&a.id)).max_by_key(|a| a.id.len()));
        app.or_else(|| self.apps.iter().find(|a| !name.is_empty() && a.name == *name)).map_or(id, |a| &a.id).clone()
    }
    /// Is `filed` what Windows made of `balloon`, a message that came with a tray icon? Another app with the same words
    /// is not meant; a sender that is no app has no name to borrow.
    pub fn same_message(&self, balloon: &os::notify::Note, filed: &os::notify::Note) -> bool {
        let from = self.sender(filed);
        (&balloon.title, &balloon.body) == (&filed.title, &filed.body) && (balloon.at - filed.at).abs() <= 5 && (from == self.sender(balloon) || self.app(&from).is_none())
    }
    /// The app a program is part of, or else the program itself.
    pub fn app_of(&self, exe: String) -> String {
        let apps: Vec<(&str, &str)> = self.apps.iter().map(|a| (a.id.as_str(), a.target.as_str())).collect();
        smooth_core::tasks::match_app("", &exe, &apps).map_or(exe, |i| self.apps[i].id.clone())
    }
    pub fn app_name(&self, id: &str) -> String {
        if let Some(a) = self.app(id) {
            return a.name.clone();
        }
        self.names.get(id).cloned().unwrap_or_else(|| os::util::file_stem(id))
    }
    pub fn app(&self, id: &str) -> Option<&os::apps::App> {
        self.apps.iter().find(|a| a.id == id)
    }
    pub fn pins(&self) -> &[String] {
        self.cfg.bar.pins.as_deref().unwrap_or(&self.taskbar_pins)
    }
    /// Whether the bar of a screen leaves out what is on the others.
    fn own_only(&self, monitor: isize) -> bool {
        let on = self.cfg.bar.apps_on;
        self.bars.len() > 1 && (on == AppsOn::Own || on == AppsOn::MainAndOwn && monitor != self.main)
    }
    /// Whether a window counts as being on a screen. Those on a screen without a bar are with the main one, or no bar had them.
    fn belongs(&self, w: &os::wins::Win, monitor: isize) -> bool {
        w.monitor == monitor || monitor == self.main && !self.bars.contains(&w.monitor)
    }
    /// The screens that can differ from each other. One alone follows the settings for all of them.
    pub fn choice(&self) -> &[Display] {
        if self.cfg.bar.all_screens && self.displays.len() > 1 {
            &self.displays
        } else {
            &[]
        }
    }
    pub fn only(&self) -> Option<&Display> {
        self.choice().iter().find(|d| Some(&d.key) == self.only.as_ref())
    }
    /// What the settings call a screen.
    fn key(&self, monitor: isize) -> &str {
        self.choice().iter().find(|d| d.monitor == monitor).map_or("", |d| &d.key)
    }
    pub fn hide_on(&self, monitor: isize) -> Hide {
        self.cfg.bar.hide_on(self.key(monitor))
    }
    /// The islands of a screen, from left to right.
    pub fn islands_on(&self, monitor: isize) -> impl Iterator<Item = Island> + '_ {
        let key = self.key(monitor);
        self.cfg.bar.islands().filter(move |i| self.cfg.bar.is_on(*i, key))
    }
    /// The app buttons of one screen.
    pub fn tasks_on(&self, monitor: isize) -> Vec<Task> {
        if !self.own_only(monitor) {
            return self.tasks.clone();
        }
        smooth_core::tasks::only(&self.tasks, monitor == self.main, |h| self.wins.iter().any(|w| w.hwnd == h && self.belongs(w, monitor)))
    }
    /// The windows an app button of that screen stands for, front to back. If they are all elsewhere, those.
    pub fn windows_on(&self, id: &str, monitor: isize) -> Vec<&os::wins::Win> {
        let all: Vec<_> = self.wins.iter().filter(|w| self.owner.get(&w.hwnd).is_some_and(|o| o == id)).collect();
        let own: Vec<_> = all.iter().copied().filter(|w| self.belongs(w, monitor)).collect();
        if own.is_empty() || !self.own_only(monitor) {
            all
        } else {
            own
        }
    }
    pub fn pill(&self) -> Pill {
        let now = Instant::now();
        let toast = self.toast.as_ref().map(|t| t.until).filter(|t| *t > now);
        let shot = self.shot.map(|s| s.until).filter(|t| *t > now);
        if self.volume_until.is_some_and(|t| t > now) {
            Pill::Volume
        } else if self.keyboard_until.is_some_and(|t| t > now) && self.keyboard.layout().is_some() {
            Pill::Keyboard
        } else if shot.is_some() && shot > toast {
            // Of these two whichever came last.
            Pill::Shot
        } else if toast.is_some() {
            Pill::Toast
        } else if self.code.as_ref().is_some_and(|c| c.until > now) {
            Pill::Code
        } else if self.track.is_some() && self.song_until.is_some_and(|t| t > now) {
            Pill::Media
        } else if self.timer.is_some() {
            Pill::Timer
        } else if self.track.as_ref().is_some_and(|t| t.playing) {
            Pill::Media
        } else if let Some((start, title)) = self.next_event() {
            Pill::Next(start, title.into())
        } else if !self.busy_agents().is_empty() {
            Pill::Agents
        } else if self.track.is_some() {
            Pill::Media
        } else {
            Pill::Idle
        }
    }
    /// Between two songs Windows reports a pause, or nothing at all, for a moment. Whether that is worth waiting for: the
    /// pill would show something else in between. `open`: somebody is looking at the button, which must answer at once.
    pub fn between_songs(&self, next: Option<&os::media::Track>, open: bool) -> bool {
        let Some(now) = &self.track else { return false };
        let Some(next) = next else { return true };
        !open && now.playing && !next.playing && now.app == next.app && (self.next_event().is_some() || !self.busy_agents().is_empty())
    }
    /// How long the pill shows what has become of the music, if that is news.
    pub fn song_news(&self, next: Option<&os::media::Track>) -> Option<Duration> {
        let (was, is) = (self.track.as_ref()?, next.filter(|_| self.cfg.home.new_songs)?);
        if (&was.title, &was.artist, &was.app) != (&is.title, &is.artist, &is.app) {
            is.playing.then_some(Duration::from_millis(2500))
        } else {
            (was.playing != is.playing).then_some(Duration::from_millis(1500))
        }
    }
    /// T3 Code, if it is installed.
    pub fn t3(&self) -> Option<&os::apps::App> {
        self.apps.iter().find(|a| a.name.starts_with("T3 Code"))
    }
    /// The agents that wait for the user, or else those at work, if that is of interest.
    pub fn busy_agents(&self) -> Vec<&Agent> {
        let all = || self.agents.iter().flatten();
        let waiting: Vec<_> = all().filter(|a| a.phase.waits()).collect();
        if waiting.is_empty() && self.cfg.alerts.agents == Agents::All {
            all().filter(|a| a.phase == Phase::Working).collect()
        } else {
            waiting
        }
    }
    /// Does a program want the user?
    pub fn alert(&self, t: &Task) -> bool {
        t.windows.iter().any(|w| self.attention.contains(w)) || !t.windows.is_empty() && self.t3().is_some_and(|a| a.id == t.id) && self.agents.iter().flatten().any(|a| a.phase.waits())
    }
    /// The first event starting within the hour, own ones included.
    fn next_event(&self) -> Option<(i64, &str)> {
        let events = self.events.iter().filter(|e| !e.all_day).map(|e| (e.start, e.title.as_str()));
        // Without a time they are kept at midnight.
        let own = self.own.iter().filter(|e| minutes(e.start) != 0).map(|e| (e.start, e.title.as_str()));
        events.chain(own).filter(|e| (self.now - 300..=self.now + 3600).contains(&e.0)).min_by_key(|e| e.0)
    }
    /// What there is on one day: events of the calendars, and own ones with their numbers.
    fn planned(&self, day: Date) -> (impl Iterator<Item = &Event>, impl Iterator<Item = (usize, &OwnEvent)>) {
        let (a, b) = (day.at(0), day.add(1).at(0));
        (self.events.iter().filter(move |e| e.start < b && e.end.max(e.start + 1) > a), self.own.iter().enumerate().filter(move |(_, e)| e.start >= a && e.start < b))
    }
    /// How many that are, for the dots under a day. More than `most` are not counted.
    pub fn count(&self, day: Date, most: usize) -> usize {
        let (events, own) = self.planned(day);
        events.map(drop).chain(own.map(drop)).take(most).count()
    }
    /// Events of one day, own ones included, in order: start, end, title, place, index of an own event.
    pub fn agenda(&self, day: Date) -> Vec<(i64, i64, String, String, Option<usize>)> {
        let (a, b) = (day.at(0), day.add(1).at(0));
        let (events, own) = self.planned(day);
        let mut v: Vec<_> = events.map(|e| (if e.all_day { a } else { e.start }, if e.all_day { b } else { e.end }, e.title.clone(), e.place.clone(), None)).collect();
        v.extend(own.map(|(i, e)| (e.start, e.start, e.title.clone(), String::new(), Some(i))));
        v.sort_by(|a, b| a.0.cmp(&b.0).then(a.2.cmp(&b.2)));
        v
    }
    /// The day so many leaves of the calendar further: months when a whole one is open, otherwise weeks.
    pub fn leaf(&self, n: i64) -> Date {
        if self.month {
            self.day.add_months(n as i32)
        } else {
            self.day.add(n * 7)
        }
    }
    /// The one on show first: it may know about a tray icon.
    pub fn note(&self, id: u32) -> Option<&os::notify::Note> {
        self.toast.iter().map(|t| &t.note).chain(&self.notes).find(|n| n.id == id)
    }
    pub fn unread(&self) -> usize {
        self.notes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn with(apps: Vec<os::apps::App>) -> State {
        let mut st = State::new(Config::default(), os::util::SystemLook { dark: true, transparency: true, animations: true, h24: true, language: "en", accent: None });
        st.apps = apps;
        st
    }
    #[test]
    fn a_program_is_not_taken_for_an_app_without_one() {
        let app = |id: &str, target: &str| os::apps::App { id: id.into(), target: target.into(), ..Default::default() };
        let st = with(vec![app("Store!App", ""), app("Maker.Game", r"C:\Game\GameLauncher.exe")]);
        for (exe, id) in [("", ""), (r"C:\Game\Bin\Game.exe", "Maker.Game"), (r"C:\Other\o.exe", r"C:\Other\o.exe")] {
            assert_eq!(st.app_of(exe.into()), id);
        }
    }
    #[test]
    fn a_message_is_known_again_by_its_words_and_its_sender() {
        let st = with(["Mail", "Chat"].map(|id| os::apps::App { id: id.into(), name: id.into(), ..Default::default() }).into());
        let note = |id, aumid: &str, body: &str, at| os::notify::Note {
            id,
            app: String::new(),
            aumid: aumid.into(),
            title: "Hi".into(),
            body: body.into(),
            at,
            face: None,
            link: None,
            source: None,
            tray: None,
        };
        let balloon = note(0, "Mail", "there", 100);
        let filed = [note(1, "Mail", "there", 101), note(2, "Some.Program", "there", 100), note(3, "Chat", "there", 100), note(4, "Mail", "you", 100), note(5, "Mail", "there", 90)];
        assert_eq!(filed.map(|n| st.same_message(&balloon, &n)), [true, true, false, false, false]);
    }
    #[test]
    fn a_second_screen_shows_what_is_on_it() {
        let mut st = State::new(Config::default(), os::util::SystemLook { dark: true, transparency: true, animations: true, h24: true, language: "en", accent: None });
        (st.main, st.bars) = (1, vec![1, 2]);
        for (hwnd, id, monitor) in [(10, "a", 1), (11, "a", 2), (12, "b", 1)] {
            st.wins.push(os::wins::Win { hwnd, title: "x".into(), aumid: id.into(), exe: String::new(), pid: 1, minimized: false, monitor });
            st.owner.insert(hwnd, id.into());
        }
        let task = |id: &str, windows: &[isize], pinned| Task { id: id.into(), windows: windows.to_vec(), pinned };
        st.tasks = vec![task("pin", &[], true), task("a", &[10, 11], false), task("b", &[12], false)];
        let shown = |st: &State, m| st.tasks_on(m).iter().map(|t| format!("{}{}", t.id, t.windows.len())).collect::<Vec<_>>().join(" ");
        let windows = |st: &State, id, m| st.windows_on(id, m).iter().map(|w| w.hwnd).collect::<Vec<_>>();
        assert_eq!((shown(&st, 1), shown(&st, 2)), ("pin0 a2 b1".into(), "pin0 a2 b1".into()));
        st.cfg.bar.apps_on = AppsOn::MainAndOwn;
        assert_eq!((shown(&st, 1), shown(&st, 2)), ("pin0 a2 b1".into(), "a1".into()));
        assert_eq!((windows(&st, "a", 1), windows(&st, "a", 2)), (vec![10, 11], vec![11]));
        assert_eq!(windows(&st, "b", 2), [12], "better the one elsewhere than a second one");
        st.cfg.bar.apps_on = AppsOn::Own;
        assert_eq!((shown(&st, 1), shown(&st, 2)), ("pin0 a1 b1".into(), "a1".into()));
        // Nor may a window on a screen without a bar go missing.
        st.wins.push(os::wins::Win { hwnd: 13, title: "x".into(), aumid: "c".into(), exe: String::new(), pid: 1, minimized: false, monitor: 3 });
        st.owner.insert(13, "c".into());
        st.tasks.push(task("c", &[13], false));
        assert_eq!((shown(&st, 1), shown(&st, 2), windows(&st, "c", 1)), ("pin0 a1 b1 c1".into(), "a1".into(), vec![13]));
        // With a single bar nothing is left out.
        st.bars = vec![1];
        assert_eq!(shown(&st, 1), "pin0 a2 b1 c1");
    }
    #[test]
    fn screens_are_told_apart() {
        let m = |id, n: u8, x| os::util::Monitor { id, name: format!(r"\\.\DISPLAY{n}"), x, y: 0, w: 1920, h: 1080, scale: 1.0, primary: id == 1 };
        let all = [m(1, 1, 0), m(2, 2, -1920), m(3, 3, 1920), m(4, 4, 3840), m(5, 5, 5760)];
        let name = |n: u8, path: &str, label: &str| (format!(r"\\.\DISPLAY{n}"), os::util::MonitorName { path: path.into(), label: label.into() });
        let names = HashMap::from([name(1, "p1", "Desk"), name(2, "p2", "Desk"), name(3, "p3", ""), name(4, "twin", "Glasses"), name(5, "twin", "Remote")]);
        let v = Display::list(&all, &names);
        assert_eq!(v.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["Desk (2)", "Desk (1)", "Screen 3", "Glasses", "Remote"]);
        assert_eq!(v.iter().map(|d| d.key.as_str()).collect::<Vec<_>>(), ["p1", "p2", "p3", r"\\.\DISPLAY4", r"\\.\DISPLAY5"]);
    }
    #[test]
    fn what_is_said_of_one_screen_counts_beside_others() {
        let mut st = State::new(Config::default(), os::util::SystemLook { dark: true, transparency: true, animations: true, h24: true, language: "en", accent: None });
        let display = |monitor, key: &str| Display { monitor, key: key.into(), name: key.into() };
        st.displays = vec![display(1, "desk"), display(2, "tv")];
        st.cfg.bar.on_screen("tv", |s| (s.hide, s.without) = (Some(Hide::Always), vec![Island::Status]));
        st.only = Some("tv".into());
        assert_eq!((st.hide_on(1), st.hide_on(2), st.only().map(|d| d.monitor)), (Hide::Never, Hide::Always, Some(2)));
        assert_eq!((st.islands_on(1).count(), st.islands_on(2).count()), (7, 6));
        // Alone, a screen without a clock would be the only one there is.
        st.displays.remove(0);
        assert_eq!((st.hide_on(2), st.islands_on(2).count(), st.only()), (Hide::Never, 7, None));
    }
    #[test]
    fn the_calendar_turns_by_what_it_shows() {
        let mut st = State::new(Config::default(), os::util::SystemLook { dark: true, transparency: true, animations: true, h24: true, language: "en", accent: None });
        st.day = Date::new(2026, 1, 31);
        assert_eq!(st.leaf(-1), Date::new(2026, 1, 24));
        st.month = true;
        assert_eq!([st.leaf(1), st.leaf(-2)], [Date::new(2026, 2, 28), Date::new(2025, 11, 30)]);
    }
    #[test]
    fn a_stale_notification_click_cannot_open_a_different_toast() {
        let mut st = State::new(Config::default(), os::util::SystemLook { dark: true, transparency: true, animations: true, h24: true, language: "en", accent: None });
        let note = |id| os::notify::Note { id, app: String::new(), aumid: String::new(), title: String::new(), body: String::new(), at: 0, face: None, link: None, source: None, tray: None };
        st.notes.push(note(1));
        st.toast = Some(Toast { note: note(2), until: Instant::now(), to: To::Sender });
        assert_eq!(st.note(1), Some(&note(1)));
        assert_eq!(st.note(2), Some(&note(2)));
        st.notes.clear();
        assert_eq!(st.note(1), None);
    }
    fn track(app: &str, playing: bool) -> os::media::Track {
        os::media::Track {
            app: app.into(),
            title: "Song".into(),
            artist: String::new(),
            cover: None,
            playing,
            position: 0.0,
            duration: 0.0,
            at: Instant::now(),
            can_next: true,
            can_prev: true,
            can_seek: true,
            sources: 1,
        }
    }
    #[test]
    fn the_pill_keeps_the_song_until_the_next_one() {
        let mut st = State::new(Config::default(), os::util::SystemLook { dark: true, transparency: true, animations: true, h24: true, language: "en", accent: None });
        assert!(!st.between_songs(None, false));
        st.track = Some(track("a", true));
        let (paused, other) = (track("a", false), track("b", false));
        assert!(st.between_songs(None, false) && !st.between_songs(Some(&track("a", true)), false));
        assert!(!st.between_songs(Some(&paused), false), "the song stays in the pill anyway");
        st.now = Date::new(2026, 12, 24).at(14 * 60 + 30);
        st.own = vec![OwnEvent { title: "Dentist".into(), start: st.now + 600 }];
        assert!(st.between_songs(Some(&paused), false));
        assert!(!st.between_songs(Some(&paused), true) && !st.between_songs(Some(&other), false));
    }
    #[test]
    fn a_new_song_is_shown_for_a_moment_if_that_is_wanted() {
        let mut st = State::new(Config::default(), os::util::SystemLook { dark: true, transparency: true, animations: true, h24: true, language: "en", accent: None });
        let song = |title: &str, playing| os::media::Track { title: title.into(), ..track("a", playing) };
        let (a, b) = (song("One", true), song("Two", true));
        assert!(st.song_news(Some(&a)).is_none(), "it was already playing when Smooth began");
        st.track = Some(a.clone());
        assert!(st.song_news(Some(&b)).is_none(), "nobody asked for it");
        st.cfg.home.new_songs = true;
        assert!(st.song_news(Some(&b)).is_some() && st.song_news(Some(&song("One", false))).is_some());
        assert!(st.song_news(Some(&a)).is_none() && st.song_news(None).is_none());
        st.timer = Some(Timer { ends: Instant::now(), total: 60, paused: None, focus: false });
        assert!(st.pill() == Pill::Timer);
        st.song_until = Some(Instant::now() + Duration::from_secs(9));
        assert!(st.pill() == Pill::Media);
    }
    #[test]
    fn a_holiday_lasts_all_day() {
        let mut st = State::new(Config::default(), os::util::SystemLook { dark: true, transparency: true, animations: true, h24: true, language: "en", accent: None });
        let d = Date::new(2026, 12, 24);
        assert_eq!(st.count(d, 3), 0);
        st.events = vec![Event { title: "Holiday".into(), place: String::new(), start: d.at(0), end: d.add(2).at(0), all_day: true, meeting_url: None }];
        for day in [d, d.add(1)] {
            let v = st.agenda(day);
            assert_eq!((v.len(), v[0].0, v[0].1), (1, day.at(0), day.add(1).at(0)));
        }
        assert!(st.agenda(d.add(2)).is_empty());
        st.own = (0..5).map(|h| OwnEvent { title: "x".into(), start: d.at(h * 60) }).collect();
        assert_eq!([st.count(d, 3), st.count(d, 9), st.count(d.add(1), 3), st.count(d.add(2), 3)], [3, 6, 1, 0]);
    }
    #[test]
    fn the_pill_shows_events_of_your_own() {
        let mut st = State::new(Config::default(), os::util::SystemLook { dark: true, transparency: true, animations: true, h24: true, language: "en", accent: None });
        let d = Date::new(2026, 12, 24);
        let own = |title: &str, start| OwnEvent { title: title.into(), start };
        st.now = d.at(14 * 60 + 30);
        st.own = vec![own("Later", d.at(16 * 60)), own("Dentist", d.at(15 * 60))];
        assert_eq!(st.pill(), Pill::Next(d.at(15 * 60), "Dentist".into()));
        st.events = vec![Event { title: "Call".into(), place: String::new(), start: d.at(14 * 60 + 45), end: d.at(15 * 60), all_day: false, meeting_url: None }];
        assert_eq!(st.pill(), Pill::Next(d.at(14 * 60 + 45), "Call".into()));
        // One without a time is kept at midnight, and does not start then.
        st.now = d.at(23 * 60 + 30);
        st.own = vec![own("Birthday", d.add(1).at(0))];
        assert_eq!(st.next_event(), None);
    }
}
