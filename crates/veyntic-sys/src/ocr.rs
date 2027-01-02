//! #10 原生離線螢幕 OCR 辨識與 #3 表格偵測轉 Markdown / CSV（Windows 10/11 內建 `Windows.Media.Ocr`）。
//! 免下載模型、零聯網、零 API 費用。

use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;

/// 單一 OCR 辨識詞彙與其在影像中的邊界座標。
#[derive(Clone, Debug, PartialEq)]
pub struct OcrWordBox {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// 檢查系統目前是否具備可用的離線 OCR 引擎。
pub fn is_ocr_available() -> bool {
    OcrEngine::TryCreateFromUserProfileLanguages().is_ok()
}

/// 辨識 top-down 32-bit BGRA 影像中的文字。
pub fn recognize_bgra(w: u32, h: u32, bgra: &[u8]) -> Result<String, String> {
    let expected = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    if w == 0 || h == 0 || bgra.len() < expected {
        return Err("影像尺寸或資料無效".into());
    }
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|_| "系統未安裝可用的離線 OCR 語言套件".to_string())?;

    let writer = DataWriter::new().map_err(|e| format!("建立 OCR 緩衝失敗：{e}"))?;
    writer
        .WriteBytes(&bgra[..expected])
        .map_err(|e| format!("寫入 OCR 影像緩衝失敗：{e}"))?;
    let buf = writer
        .DetachBuffer()
        .map_err(|e| format!("轉換 OCR 緩衝失敗：{e}"))?;
    let bmp = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buf,
        BitmapPixelFormat::Bgra8,
        w as i32,
        h as i32,
        BitmapAlphaMode::Premultiplied,
    )
    .map_err(|e| format!("建立 OCR SoftwareBitmap 失敗：{e}"))?;

    let res = engine
        .RecognizeAsync(&bmp)
        .map_err(|e| format!("啟動 OCR 失敗：{e}"))?
        .join()
        .map_err(|e| format!("OCR 執行失敗：{e}"))?;

    let lines = res.Lines().map_err(|e| format!("讀取 OCR 結果失敗：{e}"))?;
    let mut out = Vec::new();
    for line in lines {
        if let Ok(t) = line.Text() {
            let s = t.to_string();
            if !s.trim().is_empty() {
                out.push(s);
            }
        }
    }
    Ok(out.join("\n"))
}

/// 辨識影像並回傳每個詞彙的文字與 BoundingRect 座標（供 #3 表格偵測使用）。
pub fn recognize_bgra_words(w: u32, h: u32, bgra: &[u8]) -> Result<Vec<OcrWordBox>, String> {
    let expected = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    if w == 0 || h == 0 || bgra.len() < expected {
        return Err("影像尺寸或資料無效".into());
    }
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|_| "系統未安裝可用的離線 OCR 語言套件".to_string())?;
    let writer = DataWriter::new().map_err(|e| format!("建立 OCR 緩衝失敗：{e}"))?;
    writer
        .WriteBytes(&bgra[..expected])
        .map_err(|e| format!("寫入 OCR 影像緩衝失敗：{e}"))?;
    let buf = writer
        .DetachBuffer()
        .map_err(|e| format!("轉換 OCR 緩衝失敗：{e}"))?;
    let bmp = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buf,
        BitmapPixelFormat::Bgra8,
        w as i32,
        h as i32,
        BitmapAlphaMode::Premultiplied,
    )
    .map_err(|e| format!("建立 OCR SoftwareBitmap 失敗：{e}"))?;
    let res = engine
        .RecognizeAsync(&bmp)
        .map_err(|e| format!("啟動 OCR 失敗：{e}"))?
        .join()
        .map_err(|e| format!("OCR 執行失敗：{e}"))?;
    let lines = res.Lines().map_err(|e| format!("讀取 OCR 結果失敗：{e}"))?;
    let mut words = Vec::new();
    for line in lines {
        if let Ok(line_words) = line.Words() {
            for word in line_words {
                if let (Ok(t), Ok(r)) = (word.Text(), word.BoundingRect()) {
                    let s = t.to_string();
                    if !s.trim().is_empty() {
                        words.push(OcrWordBox {
                            text: s,
                            x: r.X,
                            y: r.Y,
                            w: r.Width,
                            h: r.Height,
                        });
                    }
                }
            }
        }
    }
    Ok(words)
}

/// 依詞彙 `(x, y)` 座標聚類為二維表格列×欄（純演算法，無 WinRT 相依）。
pub fn cluster_words_to_table(words: &[OcrWordBox]) -> Vec<Vec<String>> {
    if words.is_empty() {
        return Vec::new();
    }
    let avg_h = (words.iter().map(|w| w.h.max(8.0)).sum::<f32>() / words.len() as f32).max(10.0);
    let row_tol = avg_h * 0.65;

    let mut sorted = words.to_vec();
    sorted.sort_by(|a, b| (a.y + a.h * 0.5).total_cmp(&(b.y + b.h * 0.5)));

    // 1. 依 y 中心分列
    let mut rows: Vec<(f32, Vec<OcrWordBox>)> = Vec::new();
    for w in sorted {
        let cy = w.y + w.h * 0.5;
        if let Some(last) = rows.last_mut().filter(|(ry, _)| (cy - *ry).abs() <= row_tol) {
            let n = last.1.len() as f32;
            last.0 = (last.0 * n + cy) / (n + 1.0);
            last.1.push(w);
        } else {
            rows.push((cy, vec![w]));
        }
    }

    // 2. 投影所有詞彙的 x 起始位置，聚類為欄位基準
    let mut xs: Vec<f32> = words.iter().map(|w| w.x).collect();
    xs.sort_by(f32::total_cmp);
    let col_gap = (avg_h * 1.4).max(24.0);
    let mut col_anchors: Vec<f32> = Vec::new();
    for x in xs {
        if col_anchors.last().is_some_and(|last| (x - *last).abs() <= col_gap) {
            continue;
        }
        col_anchors.push(x);
    }
    if col_anchors.is_empty() {
        return Vec::new();
    }
    let ncols = col_anchors.len();
    let mut table: Vec<Vec<String>> = Vec::with_capacity(rows.len());
    for (_, mut rwords) in rows {
        rwords.sort_by(|a, b| a.x.total_cmp(&b.x));
        let mut cells = vec![String::new(); ncols];
        for w in rwords {
            let ci = col_anchors
                .iter()
                .enumerate()
                .min_by(|(_, ax), (_, bx)| (w.x - **ax).abs().total_cmp(&(w.x - **bx).abs()))
                .map(|(i, _)| i)
                .unwrap_or(0);
            if !cells[ci].is_empty() {
                cells[ci].push(' ');
            }
            cells[ci].push_str(w.text.trim());
        }
        table.push(cells);
    }
    table
}

/// 將二維表格格式化為 Markdown 表格。
pub fn format_table_markdown(rows: &[Vec<String>]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    if cols == 0 {
        return String::new();
    }
    let mut out = String::new();
    for (ri, row) in rows.iter().enumerate() {
        out.push('|');
        for c in 0..cols {
            let cell = row.get(c).map(String::as_str).unwrap_or("").replace('|', "\\|");
            out.push_str(&format!(" {cell} |"));
        }
        out.push('\n');
        if ri == 0 {
            out.push('|');
            for _ in 0..cols {
                out.push_str(" --- |");
            }
            out.push('\n');
        }
    }
    out
}

/// 將二維表格格式化為 RFC 4180 CSV（防 Excel 公式注入）。
pub fn format_table_csv(rows: &[Vec<String>]) -> String {
    let mut out = String::new();
    for row in rows {
        let escaped: Vec<String> = row
            .iter()
            .map(|c| {
                let safe = if c.starts_with(['=', '+', '-', '@']) {
                    format!("'{c}")
                } else {
                    c.clone()
                };
                if safe.contains([',', '"', '\n', '\r']) {
                    format!("\"{}\"", safe.replace('"', "\"\""))
                } else {
                    safe
                }
            })
            .collect();
        out.push_str(&escaped.join(","));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clusters_words_into_markdown_and_csv_table() {
        let words = vec![
            OcrWordBox { text: "品項".into(), x: 10.0, y: 10.0, w: 40.0, h: 16.0 },
            OcrWordBox { text: "數量".into(), x: 120.0, y: 11.0, w: 40.0, h: 16.0 },
            OcrWordBox { text: "蘋果".into(), x: 12.0, y: 40.0, w: 40.0, h: 16.0 },
            OcrWordBox { text: "5".into(), x: 122.0, y: 41.0, w: 12.0, h: 16.0 },
        ];
        let table = cluster_words_to_table(&words);
        assert_eq!(table.len(), 2);
        assert_eq!(table[0], vec!["品項", "數量"]);
        assert_eq!(table[1], vec!["蘋果", "5"]);
        let md = format_table_markdown(&table);
        assert!(md.contains("| 品項 | 數量 |"));
        assert!(md.contains("| --- | --- |"));
        let csv = format_table_csv(&table);
        assert!(csv.contains("品項,數量\n蘋果,5\n"));
    }
}
