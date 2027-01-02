//! #1 全域懸浮指令面板（`Alt+Space`）。
//! 直接複用現有搜尋引擎（算式、萬用換算、App、開啟視窗、設定頁）並整合高頻桌面動作與 `note <文字>` 快速收件匣。

use crate::state::*;
use crate::ui::*;
use smooth_core::rect;

const PAD: f32 = 16.0;
const ROW: f32 = 44.0;
const MAX_VISIBLE: usize = 8;

pub fn size(ctx: Ctx) -> (f32, f32) {
    (640.0f32.min(ctx.w - 32.0), 460.0f32.min(ctx.h - 48.0))
}

/// 依查詢字串產生指令面板項目（空查詢時顯示高頻桌面效率動作）。
pub fn palette_items(st: &State, query: &str) -> Vec<Hit> {
    let q = query.trim();
    if let Some(rem) = smooth_core::quickadd::parse_quick_reminder(q) {
        return vec![Hit {
            title: format!("啟動定時提醒：{}（{}）", rem.label, smooth_core::i18n::exact(rem.secs as i64 * 1000)),
            sub: "到期時彈出膠囊提醒並播放提示音".into(),
            icon: IconRef::Glyph(g::TIMER),
            act: Act::Ext(ExtAct::StartQuickReminder(rem.secs, rem.label)),
            kind: "提醒",
            more: vec![],
            score: 2100,
        }];
    }
    if let Some(qr_text) = q.strip_prefix("qr ").filter(|t| !t.trim().is_empty()) {
        return vec![Hit {
            title: format!("產生離線 QR 浮窗：{}", qr_text.trim()),
            sub: "置頂白底黑碼，手機可直接掃描".into(),
            icon: IconRef::Glyph(g::NETWORK),
            act: Act::Ext(ExtAct::PinQrFromText(qr_text.trim().to_string())),
            kind: "QR",
            more: vec![],
            score: 2050,
        }];
    }
    if let Some(note_text) = q
        .strip_prefix("note ")
        .or_else(|| q.strip_prefix("n "))
        .filter(|t| !t.trim().is_empty())
    {
        return vec![Hit {
            title: format!("寫入收件匣筆記：{}", note_text.trim()),
            sub: "附加至 Documents\\Veyntic-Inbox.md".into(),
            icon: IconRef::Glyph(g::TODO),
            act: Act::Ext(ExtAct::AppendInboxNote(note_text.trim().to_string())),
            kind: "筆記",
            more: vec![],
            score: 2000,
        }];
    }

    let shortcuts: Vec<(&'static str, &'static str, char, Act)> = vec![
        ("跨裝置快傳（開啟／關閉）", "Web Drop 掃碼 + LocalSend v2", g::NETWORK, Act::Ext(ExtAct::ToggleTransfer)),
        ("防休眠 Awake（持續喚醒）", if st.ext.awake_active { "目前啟用中，點擊關閉" } else { "防止系統與螢幕休眠" }, g::BOLT, Act::Ext(ExtAct::ToggleAwake(None))),
        ("防休眠 Awake（30 分鐘）", "到期自動恢復系統電源設定", g::TIMER, Act::Ext(ExtAct::ToggleAwake(Some(30)))),
        ("截圖釘選桌面浮窗", "左鍵框選螢幕，置頂縮放參考圖", g::PICTURE, Act::Ext(ExtAct::ScreenPinCapture)),
        ("離線螢幕 OCR 框選辨識", "呼叫 Windows 內建 OCR，零聯網", g::TEXT, Act::Ext(ExtAct::ScreenOcrCapture)),
        ("像素尺量測工具", "框選量測寬高與對角線 px", g::CALC, Act::Ext(ExtAct::OpenPixelRuler)),
        ("色彩取樣器", "取色並複製（HEX / RGB / HSL / OKLCH）", g::PICKER, Act::ColorPicker),
        ("新增桌面便利貼", "支援圓角置頂與自動存檔", g::TODO, Act::Ext(ExtAct::NewStickyNote)),
        ("視窗左半／右半切換：左半", "分屏目前前景視窗至左半螢幕", g::SCREEN, Act::Ext(ExtAct::SnapFrontWindow(0))),
        ("視窗右半", "分屏目前前景視窗至右半螢幕", g::SCREEN, Act::Ext(ExtAct::SnapFrontWindow(1))),
        ("視窗置中 75%", "將前景視窗置中調整為 75%", g::SCREEN, Act::Ext(ExtAct::SnapFrontWindow(9))),
        ("視窗永遠置頂（切換）", "切換前景視窗 Topmost 狀態", g::PIN, Act::Ext(ExtAct::ToggleFrontTopmost)),
        ("視窗透明度微調（循環）", "100% → 90% → 75% → 60%", g::BRUSH, Act::Ext(ExtAct::CycleFrontOpacity)),
        ("跨螢幕一鍵甩窗", "將前景視窗等比移至下一台螢幕", g::SCREEN, Act::Ext(ExtAct::ThrowFrontMonitor(1))),
        ("擷取工作區佈局快照", "儲存目前所有視窗位置", g::APPS, Act::Ext(ExtAct::CaptureLayout)),
        ("剪貼簿歷史與轉換工具", "開啟 Win+V（支援 JSON/Base64/淨網址/佇列）", g::STASH, Act::Open(What::Clips)),
        ("快速圖片：去 EXIF 轉乾淨 JPG", "離線清除隱私資訊並轉檔", g::PICTURE, Act::Ext(ExtAct::QuickImageCleanJpg)),
        ("快速圖片：多圖合併 PDF", "純本地標準 PDF 1.4 合併", g::FILE, Act::Ext(ExtAct::QuickImageMergePdf)),
        ("剪貼簿文字轉離線 QR 浮窗", "純本地生成供手機掃描", g::NETWORK, Act::Ext(ExtAct::PinQrFromClipboard)),
        ("OCR 框選表格轉 Markdown", "依座標聚類表格輸出至剪貼簿", g::TEXT, Act::Ext(ExtAct::ScreenOcrTableCapture(false))),
        ("OCR 框選表格轉 CSV", "防 Excel 公式注入安全輸出", g::TEXT, Act::Ext(ExtAct::ScreenOcrTableCapture(true))),
        ("簡報聚光燈遮罩（Spotlight）", "高亮滑鼠周圍區域（Esc 關閉）", g::SCREEN, Act::Ext(ExtAct::ToggleSpotlight)),
        ("螢幕畫筆標註模式", "凍結螢幕畫重點與箭頭並複製", g::EDIT, Act::Ext(ExtAct::StartScreenAnnotate)),
        ("專注環境音／白噪音（切換）", "粉紅／深棕／雨聲／關閉", g::VOLUME[2], Act::Ext(ExtAct::CycleAmbientSound)),
        ("音訊輸出裝置輪替（喇叭⇄耳機）", "一鍵切換預設播放裝置", g::VOLUME[3], Act::Ext(ExtAct::CycleAudioOutput)),
        ("Boss Key 一鍵隱身／還原", "Ctrl+Alt+B（退出自動還原）", g::SCREEN, Act::Ext(ExtAct::ToggleBossKey)),
        ("滑鼠指標跳至下一螢幕中央", "Ctrl+Alt+J 多螢幕快速定位", g::SCREEN, Act::Ext(ExtAct::JumpCursorNextMonitor)),
        ("寬螢幕：左 25%", "21:9 / 32:9 專用分屏", g::SCREEN, Act::Ext(ExtAct::SnapFrontWindow(10))),
        ("寬螢幕：中 50%", "21:9 / 32:9 專用分屏", g::SCREEN, Act::Ext(ExtAct::SnapFrontWindow(11))),
        ("寬螢幕：右 25%", "21:9 / 32:9 專用分屏", g::SCREEN, Act::Ext(ExtAct::SnapFrontWindow(12))),
        ("寬螢幕：左 40%", "黃金分割雙視窗", g::SCREEN, Act::Ext(ExtAct::SnapFrontWindow(13))),
        ("寬螢幕：右 60%", "黃金分割雙視窗", g::SCREEN, Act::Ext(ExtAct::SnapFrontWindow(14))),
        ("寬螢幕：左 2/3", "主次視窗排版", g::SCREEN, Act::Ext(ExtAct::SnapFrontWindow(15))),
        ("寬螢幕：右 2/3", "主次視窗排版", g::SCREEN, Act::Ext(ExtAct::SnapFrontWindow(16))),
        ("複製今日工作回顧（Markdown）", "匯出今日已完成待辦與計時紀錄", g::TODO, Act::Ext(ExtAct::ExportTodayWorklog)),
        ("一鍵打包備份設定（不含金鑰）", "匯出 veyntic-backup.json", g::DOWNLOAD, Act::Ext(ExtAct::ExportBackupBundle)),
        ("從備份還原設定與筆記", "匯入 veyntic-backup.json", g::DOWNLOAD, Act::Ext(ExtAct::ImportBackupBundle)),
        ("開啟 Veyntic 擴充設定", "管理所有可選項開關與規則", g::SETTINGS, Act::Open(What::Settings(Page::Veyntic))),
        ("說明、快捷鍵與唯讀診斷", "查看系統健康報告與快捷鍵速查", g::INFO, Act::Open(What::Settings(Page::Help))),
    ];

    if q.is_empty() {
        return shortcuts
            .into_iter()
            .map(|(title, sub, glyph, act)| Hit {
                title: title.into(),
                sub: sub.into(),
                icon: IconRef::Glyph(glyph),
                act,
                kind: "指令",
                more: vec![],
                score: 500,
            })
            .collect();
    }

    let filter_cmd_only = q.starts_with('>');
    let term = if filter_cmd_only { q.strip_prefix('>').unwrap_or(q).trim() } else { q };
    let term_lower = term.to_ascii_lowercase();
    let mut out = Vec::new();

    for (title, sub, glyph, act) in shortcuts {
        if term_lower.is_empty()
            || title.to_ascii_lowercase().contains(&term_lower)
            || sub.to_ascii_lowercase().contains(&term_lower)
        {
            out.push(Hit {
                title: title.into(),
                sub: sub.into(),
                icon: IconRef::Glyph(glyph),
                act,
                kind: "指令",
                more: vec![],
                score: if filter_cmd_only { 950 } else { 700 },
            });
        }
    }

    if !filter_cmd_only {
        out.extend(crate::search::results(st, term));
    }
    out.sort_by(|a, b| b.score.cmp(&a.score));
    out.truncate(24);
    out
}

pub fn draw(ui: &mut Ui) {
    let (st, c) = (ui.st, ui.c);
    let mut a = ui.p.area().inset(PAD, PAD);
    let top = a.cut_top(46.0);
    ui.field(top, Field::Palette, "輸入指令、算式、單位換算、App 或 note 筆記…", Some(g::SEARCH), 15.5);
    a.cut_top(10.0);

    let mut foot = a.cut_bottom(22.0);
    a.cut_bottom(8.0);
    ui.text("↑↓ 選擇 · Enter 執行 · note 文字 記筆記 · > 僅篩選指令 · Esc 關閉", foot.cut_left(foot.w), 11.0, 400, c.faint);

    let items = palette_items(st, st.draft(Field::Palette));
    if items.is_empty() {
        ui.empty(a, g::SEARCH, "找不到符合的項目", "試試輸入 `note 想法` 或 `30 坪 to m2`");
        return;
    }

    let sel = st.selected.min(items.len().saturating_sub(1));
    let start = if sel >= MAX_VISIBLE { sel + 1 - MAX_VISIBLE } else { 0 };
    for (idx, item) in items.iter().enumerate().skip(start).take(MAX_VISIBLE) {
        let r = a.cut_top(ROW);
        let chosen = idx == sel;
        if chosen {
            ui.p.fill(r, 12.0, c.well);
        }
        let mut row = r.inset(10.0, 6.0);
        let icon_r = row.cut_left(28.0);
        if let IconRef::Glyph(gl) = item.icon {
            ui.p.icon(gl, icon_r, 16.0, if chosen { c.accent } else { c.dim });
        } else {
            ui.p.icon(g::APPS, icon_r, 16.0, c.dim);
        }
        row.cut_left(8.0);
        let kind_w = ui.p.measure(item.kind, 11.0, 500) + 12.0;
        let kind_r = row.cut_right(kind_w);
        ui.center(item.kind, kind_r, 11.0, 500, c.faint);
        row.cut_right(6.0);
        ui.text(&item.title, rect(row.x, row.y, row.w, 17.0), 13.5, 600, c.text);
        if !item.sub.is_empty() {
            ui.text(&item.sub, rect(row.x, row.y + 17.0, row.w, 14.0), 11.0, 400, c.dim);
        }
        ui.spot(r, &item.title, 12.0, item.act.clone());
        a.cut_top(2.0);
    }
}
