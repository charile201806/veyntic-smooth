//! Gemini Live Translate 雙向 WebSocket 協定組裝、解析與逐字稿處理
//! 完全對齊既有 `GeminiLiveTranslateEngine.cs` 的 4 組握手變體、16kHz PCM 封包、
//! 逐字稿合併／語意斷句以及 `sessionResumption` / `goAway` 欄位解析。

use serde_json::{json, Value};

/// 預設 Gemini Live Translate 模型 ID
pub const DEFAULT_MODEL_ID: &str = "models/gemini-4-live-translate";
/// Gemini Live BidiGenerateContent WebSocket 主機與路徑
pub const GEMINI_WS_HOST: &str = "generativelanguage.googleapis.com";
pub const GEMINI_WS_PATH: &str = "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
/// 支援自動探測的握手變體總數
pub const MAX_SETUP_VARIANTS: usize = 4;

/// 伺服器回傳訊息解析結果（僅擷取字幕與控制欄位，忽略語音音訊以防回音）
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedServerMessage {
    pub setup_complete: bool,
    pub input_transcript: Option<String>,
    pub output_transcript: Option<String>,
    pub turn_complete: bool,
    pub interrupted: bool,
    pub resumption_handle: Option<String>,
    pub resumable: Option<bool>,
    pub go_away: bool,
    pub go_away_time_left: Option<String>,
    pub error_message: Option<String>,
}

/// 建立 `BidiGenerateContentSetup` 握手 JSON，支援 4 組變體自動適配 API 欄位位置與選用參數：
/// - variant 0：頂層 `translationConfig` + 長會話（`slidingWindow` + `sessionResumption`）
/// - variant 1：頂層 `translationConfig`（不含長會話）
/// - variant 2：巢狀 `generationConfig.translationConfig` + 長會話
/// - variant 3：巢狀 `generationConfig.translationConfig`（不含長會話）
pub fn build_setup_json(
    model_id: &str,
    variant: usize,
    target_language_code: &str,
    resumption_handle: Option<&str>,
) -> String {
    let model = if model_id.trim().is_empty() {
        DEFAULT_MODEL_ID
    } else {
        model_id.trim()
    };
    let lang = if target_language_code.trim().is_empty() {
        "zh-TW"
    } else {
        target_language_code.trim()
    };

    let translation_config = json!({
        "targetLanguageCode": lang,
        "echoTargetLanguage": true
    });

    let nested_translation = variant == 2 || variant == 3;
    let include_long_session = variant == 0 || variant == 2;

    let mut generation_config = serde_json::Map::new();
    generation_config.insert("responseModalities".to_string(), json!(["AUDIO"]));
    if nested_translation {
        generation_config.insert("translationConfig".to_string(), translation_config.clone());
    }

    let mut setup = serde_json::Map::new();
    setup.insert("model".to_string(), json!(model));
    setup.insert(
        "generationConfig".to_string(),
        Value::Object(generation_config),
    );
    if !nested_translation {
        setup.insert("translationConfig".to_string(), translation_config);
    }
    setup.insert("inputAudioTranscription".to_string(), json!({}));
    setup.insert("outputAudioTranscription".to_string(), json!({}));

    if include_long_session {
        setup.insert(
            "contextWindowCompression".to_string(),
            json!({ "slidingWindow": {} }),
        );
        let mut resumption = serde_json::Map::new();
        if let Some(handle) = resumption_handle {
            let trimmed = handle.trim();
            if !trimmed.is_empty() {
                resumption.insert("handle".to_string(), json!(trimmed));
            }
        }
        setup.insert("sessionResumption".to_string(), Value::Object(resumption));
    }

    json!({ "setup": Value::Object(setup) }).to_string()
}

/// 建立 16kHz PCM 即時音訊封包 JSON
pub fn build_realtime_audio_json(pcm16_bytes: &[u8]) -> String {
    let b64 = base64_encode(pcm16_bytes);
    json!({
        "realtimeInput": {
            "audio": {
                "mimeType": "audio/pcm;rate=16000",
                "data": b64
            }
        }
    })
    .to_string()
}

/// 建立音訊靜音段落結束通知 JSON（節省免費額度）
pub fn build_audio_stream_end_json() -> String {
    json!({
        "realtimeInput": {
            "audioStreamEnd": true
        }
    })
    .to_string()
}

/// 快速判斷伺服器 JSON 是否含逐字稿或控制欄位（直接跳過大型純音訊回傳，節省 CPU 與防回音）
pub fn has_relevant_server_field(json_text: &str) -> bool {
    if json_text.is_empty() {
        return false;
    }
    json_text.contains("Transcription")
        || json_text.contains("transcription")
        || json_text.contains("turnComplete")
        || json_text.contains("interrupted")
        || json_text.contains("setupComplete")
        || json_text.contains("sessionResumption")
        || json_text.contains("goAway")
        || json_text.contains("\"error\"")
}

/// 解析伺服器回傳 JSON 訊息
pub fn parse_server_message(json_text: &str) -> ParsedServerMessage {
    let mut parsed = ParsedServerMessage::default();
    if !has_relevant_server_field(json_text) {
        return parsed;
    }
    let Ok(root) = serde_json::from_str::<Value>(json_text) else {
        return parsed;
    };

    if root.get("setupComplete").is_some() {
        parsed.setup_complete = true;
    }

    if let Some(err) = root.get("error").and_then(|v| v.as_object()) {
        let msg = err
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("Gemini Live 伺服器回報錯誤。");
        parsed.error_message = Some(sanitize_error_message(msg));
    }

    if let Some(content) = root.get("serverContent").and_then(|v| v.as_object()) {
        if let Some(text) = content
            .get("inputTranscription")
            .and_then(|v| v.get("text"))
            .and_then(|v| v.as_str())
        {
            parsed.input_transcript = Some(text.to_string());
        }
        if let Some(text) = content
            .get("outputTranscription")
            .and_then(|v| v.get("text"))
            .and_then(|v| v.as_str())
        {
            parsed.output_transcript = Some(text.to_string());
        }
        parsed.turn_complete = content
            .get("turnComplete")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        parsed.interrupted = content
            .get("interrupted")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
    }

    if let Some(resumption) = root
        .get("sessionResumptionUpdate")
        .and_then(|v| v.as_object())
    {
        parsed.resumable = Some(
            resumption
                .get("resumable")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        );
        parsed.resumption_handle = resumption
            .get("newHandle")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
    }

    if let Some(go_away) = root.get("goAway").and_then(|v| v.as_object()) {
        parsed.go_away = true;
        parsed.go_away_time_left = go_away
            .get("timeLeft")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
    }

    parsed
}

/// 合併串流增量逐字稿片段（兼容「追加片段」與「累計覆蓋」兩種伺服器風格）
pub fn merge_transcript_chunk(current: &str, delta: &str) -> String {
    if delta.is_empty() {
        return current.to_string();
    }
    if current.is_empty() {
        return delta.to_string();
    }
    let cur_trim = current.trim();
    let delta_trim = delta.trim();
    if delta_trim.is_empty() {
        return current.to_string();
    }
    if cur_trim.is_empty() {
        return delta.to_string();
    }
    if cur_trim == delta_trim {
        return current.to_string();
    }
    if delta_trim.starts_with(cur_trim) {
        return delta.to_string();
    }
    if delta_trim.chars().count() >= 4 && cur_trim.ends_with(delta_trim) {
        return current.to_string();
    }
    let prev_end = current.chars().last().unwrap_or(' ');
    let next_start = delta.chars().next().unwrap_or(' ');
    if prev_end.is_ascii_alphanumeric() && next_start.is_ascii_alphanumeric() {
        format!("{} {}", current, delta)
    } else {
        format!("{}{}", current, delta)
    }
}

/// 判斷文字結尾是否為完整句末標點
pub fn ends_with_sentence_punctuation(text: &str) -> bool {
    let trimmed = text.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    for i in (0..chars.len()).rev() {
        let c = chars[i];
        if matches!(c, '」' | '』' | '”' | '"' | ')' | '）') {
            continue;
        }
        return is_sentence_end_char(&chars, i);
    }
    false
}

/// 語意邊界斷句器：優先切在完整句末標點，其次切在長句逗號／分號邊界，保留未完結後半句
pub fn try_extract_committed_sentence(text: &str) -> Option<(String, String)> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let len = chars.len();

    let mut first_end: Option<usize> = None;
    for i in 0..len {
        if !is_sentence_end_char(&chars, i) {
            continue;
        }
        let mut cut = i + 1;
        while cut < len && is_trailing_closer(chars[cut]) {
            cut += 1;
        }
        if first_end.is_none() {
            first_end = Some(cut);
        }
        if cut >= 8 {
            if cut == len && cut < 14 {
                return None;
            }
            let committed: String = chars[..cut].iter().collect();
            let remainder: String = chars[cut..].iter().collect();
            let c_trim = committed.trim().to_string();
            if !c_trim.is_empty() {
                return Some((c_trim, remainder.trim_start().to_string()));
            }
        }
    }

    if let Some(end_idx) = first_end {
        if len >= 22 {
            let committed: String = chars[..end_idx].iter().collect();
            let remainder: String = chars[end_idx..].iter().collect();
            let c_trim = committed.trim().to_string();
            if !c_trim.is_empty() {
                return Some((c_trim, remainder.trim_start().to_string()));
            }
        }
    }

    if len >= 34 {
        let search_max = (len - 1).min(44);
        for i in (16..=search_max).rev() {
            if is_clause_break_char(chars[i]) {
                let cut = i + 1;
                let committed: String = chars[..cut].iter().collect();
                let remainder: String = chars[cut..].iter().collect();
                let c_trim = committed.trim().to_string();
                if !c_trim.is_empty() {
                    return Some((c_trim, remainder.trim_start().to_string()));
                }
            }
        }
    }

    if len >= 46 {
        let mut cut = 42usize.min(len);
        for i in (26..=44.min(len - 1)).rev() {
            if chars[i].is_whitespace() {
                cut = i;
                break;
            }
        }
        let committed: String = chars[..cut].iter().collect();
        let remainder: String = chars[cut..].iter().collect();
        let c_trim = committed.trim().to_string();
        if !c_trim.is_empty() {
            return Some((c_trim, remainder.trim_start().to_string()));
        }
    }

    None
}

/// 確保任何錯誤訊息或日誌絕對不外洩 Gemini API Key（遮罩所有 `?key=...` 與 `AIza...` 片段）
pub fn sanitize_error_message(raw: &str) -> String {
    let mut out = raw.to_string();
    // 以游標向後掃描，確保多個 key=... 全部遮罩，不漏掉第二把金鑰
    let mut search_from = 0usize;
    while let Some(rel_pos) = out[search_from..].find("key=") {
        let start = search_from + rel_pos + 4;
        let end = out[start..]
            .find(|c: char| c.is_whitespace() || c == '&' || c == '"' || c == '\'' || c == ')')
            .map(|rel| start + rel)
            .unwrap_or(out.len());
        out.replace_range(start..end, "[REDACTED]");
        search_from = start + "[REDACTED]".len();
    }
    // 遮罩所有 AIza 開頭的金鑰字樣
    let mut key_search_from = 0usize;
    while let Some(rel_pos) = out[key_search_from..].find("AIza") {
        let pos = key_search_from + rel_pos;
        let end = out[pos..]
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .map(|rel| pos + rel)
            .unwrap_or(out.len());
        out.replace_range(pos..end, "[REDACTED_KEY]");
        key_search_from = pos + "[REDACTED_KEY]".len();
    }
    out
}

/// 格式化伺服器關閉或錯誤原因（繁體中文提示，絕不含金鑰）
pub fn format_close_error(close_code: Option<u16>, description: &str) -> String {
    let clean = sanitize_error_message(description.trim());
    let lower = clean.to_ascii_lowercase();
    if lower.contains("api key")
        || lower.contains("api_key")
        || lower.contains("unauthorized")
        || lower.contains("permission")
    {
        return "Gemini API 金鑰無效或無權限，請到設定重新確認金鑰。".to_string();
    }
    if lower.contains("quota")
        || lower.contains("rate")
        || lower.contains("429")
        || lower.contains("resource_exhausted")
    {
        return "Gemini 免費額度暫時達到速率上限，請稍候再試。".to_string();
    }
    if lower.contains("not found") || lower.contains("not supported") {
        return format!(
            "目前 API 金鑰或地區尚無法存取所選 Gemini Live 模型（{}）。",
            clean
        );
    }
    if !clean.is_empty() {
        let code_str = close_code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "closed".to_string());
        return format!("Gemini Live 連線關閉（{}）：{}", code_str, clean);
    }
    "Gemini Live 連線中斷。".to_string()
}

/// 純 Rust 標準 Base64 編碼（零外部依賴）
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn is_sentence_end_char(chars: &[char], idx: usize) -> bool {
    let c = chars[idx];
    if matches!(c, '。' | '！' | '？' | '!' | '?') {
        return true;
    }
    if c == '.' {
        let prev_digit = idx > 0 && chars[idx - 1].is_ascii_digit();
        let next_digit = idx + 1 < chars.len() && chars[idx + 1].is_ascii_digit();
        if prev_digit && next_digit {
            return false;
        }
        return idx + 1 == chars.len()
            || chars[idx + 1].is_whitespace()
            || !chars[idx + 1].is_ascii_alphanumeric();
    }
    false
}

fn is_clause_break_char(c: char) -> bool {
    matches!(c, '，' | '；' | '：' | '、' | ',' | ';')
}

fn is_trailing_closer(c: char) -> bool {
    matches!(
        c,
        '。' | '！' | '？' | '!' | '?' | '」' | '』' | '”' | '"' | ')' | '）'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_all_four_setup_variants_correctly() {
        for variant in 0..MAX_SETUP_VARIANTS {
            let s = build_setup_json(DEFAULT_MODEL_ID, variant, "zh-TW", Some("handle_xyz"));
            let v: Value = serde_json::from_str(&s).expect("合法 JSON");
            let setup = &v["setup"];
            assert_eq!(setup["model"], DEFAULT_MODEL_ID);
            assert_eq!(setup["generationConfig"]["responseModalities"][0], "AUDIO");

            if variant == 2 || variant == 3 {
                assert_eq!(
                    setup["generationConfig"]["translationConfig"]["targetLanguageCode"],
                    "zh-TW"
                );
                assert!(setup.get("translationConfig").is_none());
            } else {
                assert_eq!(setup["translationConfig"]["targetLanguageCode"], "zh-TW");
            }

            if variant == 0 || variant == 2 {
                assert!(setup["contextWindowCompression"].get("slidingWindow").is_some());
                assert_eq!(setup["sessionResumption"]["handle"], "handle_xyz");
            } else {
                assert!(setup.get("sessionResumption").is_none());
            }
        }
    }

    #[test]
    fn parses_transcript_resumption_and_go_away_ignoring_audio() {
        let audio_only = r#"{"serverContent":{"modelTurn":{"parts":[{"inlineData":{"mimeType":"audio/pcm","data":"AAAA"}}]}}}"#;
        assert!(!has_relevant_server_field(audio_only));

        let full = r#"{
            "serverContent": {
                "inputTranscription": {"text": "Hello world"},
                "outputTranscription": {"text": "你好世界"},
                "turnComplete": true
            },
            "sessionResumptionUpdate": {"resumable": true, "newHandle": "tok_999"},
            "goAway": {"timeLeft": "30s"}
        }"#;
        let parsed = parse_server_message(full);
        assert_eq!(parsed.input_transcript.as_deref(), Some("Hello world"));
        assert_eq!(parsed.output_transcript.as_deref(), Some("你好世界"));
        assert!(parsed.turn_complete);
        assert_eq!(parsed.resumable, Some(true));
        assert_eq!(parsed.resumption_handle.as_deref(), Some("tok_999"));
        assert!(parsed.go_away);
        assert_eq!(parsed.go_away_time_left.as_deref(), Some("30s"));
    }

    #[test]
    fn merges_transcript_chunks_and_sanitizes_keys() {
        assert_eq!(merge_transcript_chunk("Hello", "world"), "Hello world");
        assert_eq!(merge_transcript_chunk("你好", "你好世界"), "你好世界");

        let leaked = "connect failed to wss://host?key=FAKE_SECRET_123&foo=1 (AIzaSyDummyTestKey0000)";
        let safe = sanitize_error_message(leaked);
        assert!(!safe.contains("FAKE_SECRET_123"));
        assert!(!safe.contains("AIzaSyDummyTestKey0000"));
        assert!(safe.contains("[REDACTED]"));
    }

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }
}
