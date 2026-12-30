//! 主面板「工具」分頁：無縫整合跨裝置快傳、智慧省電、即時字幕（Gemini Live）與版本更新列。
//! 100% 沿用 Smooth 原生毛玻璃卡片、圓角、色彩與間距系統。
use crate::state::*;
use crate::ui::*;
use smooth_core::color::{rgb, Color};
use smooth_core::{rect, Rect};

const CARD_GAP: f32 = 7.0;
const PAD: f32 = 12.0;

/// 計算工具分頁目前展開狀態下的總內容高度（供主面板捲動區使用）。
pub fn height(st: &State) -> f32 {
    let e = &st.ext;
    let mut h = 0.0;
    // 1. 跨裝置快傳卡（含完整 26px 高的三合一分享按鈕列）
    let mut c1 = 144.0;
    if e.transfer_text_open {
        c1 += 42.0;
    }
    if e.staged_transfer.is_some() {
        c1 += 40.0;
    }
    if e.transfer_running && e.transfer_qr_open && e.transfer_qr.is_some() {
        c1 += 176.0;
    }
    if e.transfer_running && e.transfer_peers_open {
        let rows = e.transfer_peers.len().clamp(1, 4) as f32;
        c1 += 10.0 + rows * 34.0;
    }
    if e.pending_incoming.is_some() {
        c1 += 44.0;
    }
    h += c1 + CARD_GAP;

    // 2. 智慧省電卡
    h += 118.0 + CARD_GAP;

    // 3. 即時字幕卡
    let mut c3 = 116.0;
    if e.translate_key_open {
        c3 += 42.0;
    }
    h += c3 + CARD_GAP;

    // 4. 版本更新列
    h += 52.0 + 4.0;
    h
}

/// 繪製工具分頁所有卡片。
pub fn draw(ui: &mut Ui) {
    let mut a = ui.p.area();
    draw_transfer_card(ui, &mut a);
    a.cut_top(CARD_GAP);
    draw_power_card(ui, &mut a);
    a.cut_top(CARD_GAP);
    draw_translate_card(ui, &mut a);
    a.cut_top(CARD_GAP);
    draw_update_card(ui, &mut a);
}

fn draw_transfer_card(ui: &mut Ui, a: &mut Rect) {
    let (st, c) = (ui.st, ui.c);
    let e = &st.ext;
    let show_qr = e.transfer_running && e.transfer_qr_open && e.transfer_qr.is_some();
    let show_peers = e.transfer_running && e.transfer_peers_open;
    let peer_rows = if show_peers { e.transfer_peers.len().clamp(1, 4) } else { 0 };
    let card_h = 144.0
        + if e.transfer_text_open { 42.0 } else { 0.0 }
        + if e.staged_transfer.is_some() { 40.0 } else { 0.0 }
        + if show_qr { 176.0 } else { 0.0 }
        + if show_peers { 10.0 + peer_rows as f32 * 34.0 } else { 0.0 }
        + if e.pending_incoming.is_some() { 44.0 } else { 0.0 };

    let card = a.cut_top(card_h);
    ui.card(card);
    let mut r = card.inset(PAD, 9.0);

    // 標題列
    let mut top = r.cut_top(30.0);
    let toggle_label = if e.transfer_running { "關閉快傳" } else { "啟動快傳" };
    let toggle_kind = if e.transfer_running { Kind::Primary } else { Kind::Normal };
    ui.button(top.cut_right(84.0), None, toggle_label, toggle_kind, Act::Ext(ExtAct::ToggleTransfer));
    top.cut_right(6.0);
    ui.p.icon(g::NETWORK, top.cut_left(18.0), 15.0, if e.transfer_running { c.accent } else { c.dim });
    top.cut_left(7.0);
    ui.text("跨裝置快傳", rect(top.x, top.y, top.w, 17.0), 13.5, 600, c.text);
    ui.text(&e.transfer_status, rect(top.x, top.y + 16.0, top.w, 14.0), 11.0, 400, c.dim);
    r.cut_top(6.0);

    // 第二列：Web Drop 操作
    let mut row1 = r.cut_top(26.0);
    ui.button(row1.cut_right(62.0), None, "收檔夾", Kind::Normal, Act::Ext(ExtAct::OpenReceiveFolder));
    row1.cut_right(5.0);
    if e.transfer_running {
        ui.button(row1.cut_right(52.0), None, "複製", Kind::Normal, Act::Ext(ExtAct::CopyTransferUrl));
        row1.cut_right(5.0);
        let qr_lbl = if e.transfer_qr_open { "收起QR" } else { "顯示QR" };
        ui.button(
            row1.cut_right(68.0),
            None,
            qr_lbl,
            if e.transfer_qr_open { Kind::Primary } else { Kind::Normal },
            Act::Ext(ExtAct::ToggleTransferQr),
        );
        row1.cut_right(6.0);
        let pin_fmt = if e.transfer_pin.is_empty() {
            e.transfer_url.clone()
        } else {
            format!("配對碼 {} · {}", super::bar::spaced(&e.transfer_pin), e.transfer_url)
        };
        ui.text(&pin_fmt, row1, 11.5, 400, c.dim);
    } else {
        ui.text("手機掃碼免裝 App · 支援斷點續傳", row1, 11.5, 400, c.faint);
    }
    r.cut_top(6.0);

    // 第三列：LocalSend 區網裝置
    let mut row2 = r.cut_top(26.0);
    let peer_btn = if e.transfer_peers_open { "收起裝置" } else { "選擇裝置" };
    ui.button(
        row2.cut_right(74.0),
        None,
        peer_btn,
        if e.transfer_peers_open { Kind::Primary } else { Kind::Normal },
        Act::Ext(ExtAct::ToggleTransferPeers),
    );
    row2.cut_right(6.0);
    let peer_info = if e.transfer_running {
        format!("LocalSend（{}）· {} 台在線", e.transfer_alias, e.transfer_peers.len())
    } else {
        format!("LocalSend（{}）· 啟動後自動探索", e.transfer_alias)
    };
    ui.text(&peer_info, row2, 11.5, 400, c.dim);
    r.cut_top(6.0);

    // 第四列：三合一快速分享按鈕（先選內容、再選目標裝置；與上方兩列完全等高 26px）
    let share_row = r.cut_top(26.0);
    let cols = share_row.columns(4, 5.0);
    ui.button(cols[0], None, "傳檔案", Kind::Normal, Act::Ext(ExtAct::ShareTransferFile));
    ui.button(cols[1], None, "傳照片", Kind::Normal, Act::Ext(ExtAct::ShareTransferPhoto));
    ui.button(
        cols[2],
        None,
        "傳文字",
        if e.transfer_text_open { Kind::Primary } else { Kind::Normal },
        Act::Ext(ExtAct::ToggleTransferTextBox),
    );
    ui.button(cols[3], None, "貼上剪貼簿", Kind::Normal, Act::Ext(ExtAct::ShareClipboardContent));

    // 原地展開「傳文字」輸入框
    if e.transfer_text_open {
        r.cut_top(8.0);
        let mut tr_row = r.cut_top(34.0);
        ui.button(tr_row.cut_right(54.0), None, "就緒", Kind::Primary, Act::Submit(Field::TransferText));
        tr_row.cut_right(5.0);
        ui.field(tr_row, Field::TransferText, "先輸入要傳送的文字或網址（Enter 就緒後再選裝置）", None, 12.0);
    }

    // 待傳送項目預覽列（先選好檔案／照片／文字後，直接點下方裝置即可傳送）
    if let Some(staged) = &e.staged_transfer {
        r.cut_top(8.0);
        let box_r = r.cut_top(32.0);
        ui.p.fill(box_r, 9.0, c.well);
        let mut inner = box_r.inset(8.0, 0.0);
        ui.button(
            inner.cut_right(48.0).center(48.0, 22.0),
            None,
            "清除",
            Kind::Normal,
            Act::Ext(ExtAct::ClearStagedTransfer),
        );
        inner.cut_right(6.0);
        let preview = match staged {
            StagedTransferUi::File { label, is_photo, .. } => {
                if *is_photo {
                    format!("待傳送照片：{label}")
                } else {
                    format!("待傳送檔案：{label}")
                }
            }
            StagedTransferUi::ClipboardImage { label, .. } => format!("待傳送截圖：{label}"),
            StagedTransferUi::Text(txt) => {
                let single = txt.replace(['\r', '\n'], " ");
                let short: String = single.chars().take(28).collect();
                if single.chars().count() > 28 {
                    format!("待傳送文字：{short}…")
                } else {
                    format!("待傳送文字：{short}")
                }
            }
        };
        ui.text(&preview, inner, 12.0, 600, c.accent);
    }

    // 原地展開 QR Code 點陣（純 Rust 本機產生，高對比白底黑格）
    if show_qr {
        if let Some((size, modules)) = &e.transfer_qr {
            r.cut_top(8.0);
            let qr_box = r.cut_top(168.0);
            ui.p.fill(qr_box, 12.0, c.well);
            let sq = qr_box.center(132.0, 132.0).offset(0.0, -10.0);
            ui.p.fill(sq, 10.0, Color::WHITE);
            draw_qr_matrix(ui, sq.inset(8.0, 8.0), *size, modules);
            let hint = format!("手機掃描或輸入配對碼 {}", super::bar::spaced(&e.transfer_pin));
            ui.center(&hint, rect(qr_box.x, qr_box.bottom() - 22.0, qr_box.w, 18.0), 11.5, 600, c.text);
        }
    }

    // 原地展開 LocalSend 線上裝置清單
    if show_peers {
        r.cut_top(8.0);
        if e.transfer_peers.is_empty() {
            let empty_row = r.cut_top(30.0);
            ui.p.fill(empty_row, 9.0, c.well);
            let msg = if e.staged_transfer.is_some() {
                "尚未偵測到手機 LocalSend（請在手機開啟 App，或點上方「顯示QR」掃碼接收）"
            } else {
                "尚未偵測到區網裝置（請確認手機已開啟 LocalSend 並連上同一個 Wi-Fi）"
            };
            ui.center(msg, empty_row, 11.2, 400, c.faint);
        } else {
            let has_staged = e.staged_transfer.is_some();
            for peer in e.transfer_peers.iter().take(4) {
                let pr = r.cut_top(32.0).inset(0.0, 2.0);
                ui.p.fill(pr, 9.0, c.well);
                let mut inner = pr.inset(8.0, 0.0);
                if has_staged {
                    ui.button(
                        inner.cut_right(66.0).center(66.0, 22.0),
                        None,
                        "傳送給它",
                        Kind::Primary,
                        Act::Ext(ExtAct::SendStagedToPeer(peer.id.clone())),
                    );
                    inner.cut_right(6.0);
                } else {
                    ui.button(
                        inner.cut_right(54.0).center(54.0, 22.0),
                        None,
                        "傳檔案",
                        Kind::Primary,
                        Act::Ext(ExtAct::SendFileToPeer(peer.id.clone())),
                    );
                    inner.cut_right(4.0);
                    ui.button(
                        inner.cut_right(54.0).center(54.0, 22.0),
                        None,
                        "傳文字",
                        Kind::Normal,
                        Act::Ext(ExtAct::SendTextToPeer(peer.id.clone())),
                    );
                    inner.cut_right(6.0);
                }
                let label = format!("{} ({})", peer.alias, peer.ip);
                ui.text(&label, inner, 12.0, 400, c.text);
                r.cut_top(2.0);
            }
        }
    }

    // 待確認的 LocalSend 收檔請求
    if let Some(inc) = &e.pending_incoming {
        r.cut_top(6.0);
        let inc_box = r.cut_top(36.0);
        ui.p.fill(inc_box, 10.0, c.accent.alpha(0.16));
        let mut inner = inc_box.inset(8.0, 4.0);
        ui.button(inner.cut_right(46.0), None, "拒絕", Kind::Normal, Act::Ext(ExtAct::RejectIncoming(inc.session_id.clone())));
        inner.cut_right(4.0);
        ui.button(inner.cut_right(46.0), None, "接收", Kind::Primary, Act::Ext(ExtAct::AcceptIncoming(inc.session_id.clone())));
        inner.cut_right(6.0);
        ui.text(&format!("來自 {}：{}", inc.sender, inc.summary), inner, 11.5, 600, c.text);
    }
}

/// 以 Smooth 原生 Painter 繪製高對比 QR Code 點陣。
fn draw_qr_matrix(ui: &mut Ui, area: Rect, size: usize, modules: &[bool]) {
    if size == 0 || modules.len() < size * size {
        return;
    }
    let cell = (area.w.min(area.h) / size as f32).floor().max(1.0);
    let total = cell * size as f32;
    let ox = area.x + (area.w - total) * 0.5;
    let oy = area.y + (area.h - total) * 0.5;
    let dark = rgb(0x111114);
    for y in 0..size {
        let mut x = 0;
        while x < size {
            if !modules[y * size + x] {
                x += 1;
                continue;
            }
            // 水平合併相鄰黑格，大幅減少 Direct2D 繪製呼叫次數。
            let start = x;
            while x < size && modules[y * size + x] {
                x += 1;
            }
            let r = rect(ox + start as f32 * cell, oy + y as f32 * cell, (x - start) as f32 * cell + 0.2, cell + 0.2);
            ui.p.fill(r, 0.0, dark);
        }
    }
}

fn draw_power_card(ui: &mut Ui, a: &mut Rect) {
    let (st, c) = (ui.st, ui.c);
    let e = &st.ext;
    let card = a.cut_top(118.0);
    ui.card(card);
    let mut r = card.inset(PAD, 8.0);

    // 標題列
    let mut top = r.cut_top(30.0);
    ui.button(top.cut_right(56.0), None, "全還原", Kind::Normal, Act::Ext(ExtAct::RestoreSmartPower));
    top.cut_right(5.0);
    ui.button(
        top.cut_right(84.0),
        None,
        if e.power_auto_enabled { "省電中" } else { "自動省電" },
        if e.power_auto_enabled { Kind::Primary } else { Kind::Normal },
        Act::Ext(ExtAct::ToggleSmartPower),
    );
    top.cut_right(6.0);
    ui.p.icon(g::LEAF, top.cut_left(18.0), 15.0, if e.power_auto_enabled || e.power_bg_throttle { c.good } else { c.dim });
    top.cut_left(7.0);
    ui.text("智慧省電", rect(top.x, top.y, top.w, 17.0), 13.5, 600, c.text);
    let sub = match e.power_epp_value {
        Some(v) => format!("目前 EPP {v} · 不改亮度與更新率"),
        None => e.power_status.clone(),
    };
    ui.text(&sub, rect(top.x, top.y + 16.0, top.w, 14.0), 11.0, 400, c.dim);
    r.cut_top(6.0);

    // EPP 三段切換
    let mut epp_row = r.cut_top(30.0);
    ui.text("處理器 EPP", epp_row.cut_left(76.0), 12.0, 400, c.dim);
    let segs = [
        ("節能".to_string(), e.power_epp_mode == EppPreset::Eco, Act::Ext(ExtAct::SetEppPreset(EppPreset::Eco))),
        ("平衡".to_string(), e.power_epp_mode == EppPreset::Balanced, Act::Ext(ExtAct::SetEppPreset(EppPreset::Balanced))),
        ("效能".to_string(), e.power_epp_mode == EppPreset::Performance, Act::Ext(ExtAct::SetEppPreset(EppPreset::Performance))),
    ];
    ui.segments(epp_row, &segs);
    r.cut_top(6.0);

    // 自動防誤傷背景降權開關
    let bg_row = r.cut_top(30.0);
    let bg_label = if e.power_bg_throttle && e.power_throttled_count > 0 {
        format!("自動背景降權（已降權 {} 個，保護音訊／通話）", e.power_throttled_count)
    } else {
        "自動背景降權（已保護音訊／通話／瀏覽器）".into()
    };
    ui.text(&bg_label, rect(bg_row.x, bg_row.y, bg_row.w - 50.0, bg_row.h), 12.0, 400, c.text);
    ui.toggle(bg_row, 0.0, 10.0, e.power_bg_throttle, "自動背景降權", Act::Ext(ExtAct::ToggleBgThrottle));
}

fn draw_translate_card(ui: &mut Ui, a: &mut Rect) {
    let (st, c) = (ui.st, ui.c);
    let e = &st.ext;
    let card_h = 116.0 + if e.translate_key_open { 42.0 } else { 0.0 };
    let card = a.cut_top(card_h);
    ui.card(card);
    let mut r = card.inset(PAD, 8.0);

    // 標題列
    let mut top = r.cut_top(30.0);
    ui.button(
        top.cut_right(84.0),
        None,
        if e.translate_running { "關閉字幕" } else { "開啟字幕" },
        if e.translate_running { Kind::Primary } else { Kind::Normal },
        Act::Ext(ExtAct::ToggleTranslate),
    );
    top.cut_right(6.0);
    ui.p.icon(g::CAST, top.cut_left(18.0), 15.0, if e.translate_running { c.accent } else { c.dim });
    top.cut_left(7.0);
    ui.text("即時字幕（Gemini Live）", rect(top.x, top.y, top.w, 17.0), 13.5, 600, c.text);
    ui.text(&e.translate_status, rect(top.x, top.y + 16.0, top.w, 14.0), 11.0, 400, c.dim);
    r.cut_top(6.0);

    // 譯文語言切換
    let mut lang_row = r.cut_top(30.0);
    ui.text("譯文語言", lang_row.cut_left(64.0), 12.0, 400, c.dim);
    let langs = [
        ("繁體中文", "zh-TW"),
        ("English", "en-US"),
        ("日本語", "ja-JP"),
        ("한국어", "ko-KR"),
    ];
    let items: Vec<_> = langs
        .into_iter()
        .map(|(label, code)| (label.to_string(), e.translate_target_lang == code, Act::Ext(ExtAct::SetTranslateLang(code.into()))))
        .collect();
    ui.segments(lang_row, &items);
    r.cut_top(6.0);

    // 字幕位置調整與 API Key 入口
    let mut ctl = r.cut_top(28.0);
    let key_label = if e.translate_has_api_key { "金鑰 ✓" } else { "設定金鑰" };
    ui.button(
        ctl.cut_right(78.0),
        None,
        key_label,
        if e.translate_key_open { Kind::Primary } else { Kind::Normal },
        Act::Ext(ExtAct::ToggleTranslateKeyBox),
    );
    ctl.cut_right(5.0);
    ui.button(ctl.cut_right(78.0), None, "重置位置", Kind::Normal, Act::Ext(ExtAct::ResetTranslatePos));
    ctl.cut_right(5.0);
    let pos_label = if e.translate_adjusting_pos { "鎖定位置" } else { "調整位置" };
    ui.button(
        ctl.cut_right(78.0),
        None,
        pos_label,
        if e.translate_adjusting_pos { Kind::Primary } else { Kind::Normal },
        Act::Ext(ExtAct::ToggleTranslatePos),
    );
    ui.text(if e.translate_has_api_key { "DPAPI 加密已就緒" } else { "請先設定 Gemini 金鑰" }, ctl, 11.5, 400, c.dim);

    // 原地展開 API Key 遮罩輸入框
    if e.translate_key_open {
        r.cut_top(8.0);
        let mut kr = r.cut_top(34.0);
        if e.translate_has_api_key {
            ui.button(kr.cut_right(48.0), None, "清除", Kind::Quiet, Act::Ext(ExtAct::ClearApiKey));
            kr.cut_right(4.0);
        }
        ui.button(kr.cut_right(52.0), None, "儲存", Kind::Primary, Act::Submit(Field::GeminiApiKey));
        kr.cut_right(6.0);
        ui.field(kr, Field::GeminiApiKey, "貼上 Gemini API Key（按 Enter 加密儲存）", Some(g::KEY), 12.5);
    }
}

fn draw_update_card(ui: &mut Ui, a: &mut Rect) {
    let (st, c) = (ui.st, ui.c);
    let e = &st.ext;
    let card = a.cut_top(52.0);
    ui.card(card);
    let mut r = card.inset(PAD, 10.0);

    if let Some(ver) = &e.update_available_ver {
        let lbl = if e.update_downloading { "下載中…".into() } else { format!("更新至 v{ver}") };
        ui.button(r.cut_right(112.0), None, &lbl, Kind::Primary, Act::Ext(ExtAct::ApplyUpdate));
    } else {
        let lbl = if e.update_checking { "檢查中…" } else { "檢查更新" };
        ui.button(r.cut_right(76.0), None, lbl, Kind::Normal, Act::Ext(ExtAct::CheckUpdate));
    }
    r.cut_right(8.0);
    ui.p.icon(g::DOWNLOAD, r.cut_left(18.0), 15.0, if e.update_available_ver.is_some() { c.accent } else { c.dim });
    r.cut_left(7.0);
    ui.text(&format!("Veyntic Smooth v{}", veyntic_ext::EXT_VERSION), rect(r.x, r.y, r.w, 17.0), 13.0, 600, c.text);
    ui.text(&e.update_status, rect(r.x, r.y + 16.0, r.w, 14.0), 11.0, 400, c.dim);
}
