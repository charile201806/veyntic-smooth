//! #1 剪貼簿文字「一鍵送交 AI 摘要／翻譯」（複用 DPAPI Gemini API Key 與 HTTPS WinHTTP）。

use crate::{config, updater};
use serde_json::{json, Value};

const MAX_INPUT_CHARS: usize = 12_000;
const GEMINI_ENDPOINT: &str =
    "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiAssistMode {
    Summarize,
    TranslateZhTw,
}

/// 解析 Gemini generateContent REST JSON 回應中的第一段文字結果。
pub fn parse_gemini_response_text(raw: &str) -> Result<String, String> {
    let val: Value = serde_json::from_str(raw).map_err(|_| "AI 回應 JSON 格式無效".to_string())?;
    let text = val
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|c| c.get("content"))
        .and_then(|c| c.get("parts"))
        .and_then(Value::as_array)
        .and_then(|parts| {
            let joined: Vec<&str> = parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect();
            if joined.is_empty() { None } else { Some(joined.join("")) }
        })
        .ok_or_else(|| "AI 未回傳文字內容".to_string())?;
    Ok(text.trim().to_string())
}

/// 按需呼叫 Gemini REST API 執行剪貼簿文字摘要或繁體中文翻譯（金鑰透過 header 傳遞，絕不置於 URL）。
pub fn run_gemini_text_assist(text: &str, mode: AiAssistMode) -> Result<String, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("剪貼簿文字為空".into());
    }
    let key = config::load_gemini_api_key()?
        .filter(|k| !k.trim().is_empty())
        .ok_or_else(|| "尚未設定 Gemini API Key，請先於「工具 → 即時字幕」輸入金鑰".to_string())?;
    let clipped: String = trimmed.chars().take(MAX_INPUT_CHARS).collect();
    let prompt = match mode {
        AiAssistMode::Summarize => {
            format!("請以繁體中文（台灣慣用語）精簡條列摘要以下內容重點（3～5 點內，勿加前言）：\n\n{clipped}")
        }
        AiAssistMode::TranslateZhTw => {
            format!("請將以下內容自然流暢地翻譯為繁體中文（台灣慣用語），僅輸出譯文：\n\n{clipped}")
        }
    };
    let body = json!({
        "contents": [{ "parts": [{ "text": prompt }] }]
    })
    .to_string();
    let resp = updater::http::post_json(
        GEMINI_ENDPOINT,
        &[("x-goog-api-key", key.trim())],
        body.as_bytes(),
        256 * 1024,
    )?;
    parse_gemini_response_text(&resp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gemini_generate_content_json() {
        let sample = r#"{"candidates":[{"content":{"parts":[{"text":"重點一\n"},{"text":"重點二"}]}}]}"#;
        assert_eq!(parse_gemini_response_text(sample).unwrap(), "重點一\n重點二");
        assert!(parse_gemini_response_text(r#"{"candidates":[]}"#).is_err());
    }
}
