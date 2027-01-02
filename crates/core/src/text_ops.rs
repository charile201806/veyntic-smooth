//! 剪貼簿即時文字轉換管線（純 Rust、零外部依賴）。
//! 支援 JSON 縮排美化、Base64 編解碼、URL 編解碼、去除多餘換行、移除網址追蹤參數與高頻繁簡互轉。

use serde_json::Value;

/// 文字轉換操作種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextTransform {
    /// JSON 格式化（2 格縮排）
    PrettyJson,
    /// Base64 編碼（UTF-8）
    Base64Encode,
    /// Base64 解碼（UTF-8）
    Base64Decode,
    /// URL 百分比編碼
    UrlEncode,
    /// URL 百分比解碼
    UrlDecode,
    /// 合併多餘斷行與連續空白（保留分段空行）
    StripLineBreaks,
    /// 移除常見網址追蹤參數（utm_*、fbclid、gclid 等）
    CleanTrackingUrl,
    /// 簡體轉繁體（台灣常用字）
    SimpToTrad,
    /// 繁體轉簡體
    TradToSimp,
}

impl TextTransform {
    pub const ALL: [TextTransform; 9] = [
        Self::PrettyJson,
        Self::Base64Encode,
        Self::Base64Decode,
        Self::UrlEncode,
        Self::UrlDecode,
        Self::StripLineBreaks,
        Self::CleanTrackingUrl,
        Self::SimpToTrad,
        Self::TradToSimp,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::PrettyJson => "JSON",
            Self::Base64Encode => "B64編",
            Self::Base64Decode => "B64解",
            Self::UrlEncode => "URL編",
            Self::UrlDecode => "URL解",
            Self::StripLineBreaks => "去斷行",
            Self::CleanTrackingUrl => "淨網址",
            Self::SimpToTrad => "簡→繁",
            Self::TradToSimp => "繁→簡",
        }
    }
}

/// 執行指定的文字轉換管線。
pub fn transform(text: &str, op: TextTransform) -> Result<String, &'static str> {
    if text.is_empty() {
        return Err("內容為空");
    }
    match op {
        TextTransform::PrettyJson => {
            let v: Value = serde_json::from_str(text.trim()).map_err(|_| "不是有效的 JSON")?;
            serde_json::to_string_pretty(&v).map_err(|_| "JSON 格式化失敗")
        }
        TextTransform::Base64Encode => Ok(b64_encode(text.as_bytes())),
        TextTransform::Base64Decode => {
            let bytes = b64_decode(text)?;
            String::from_utf8(bytes).map_err(|_| "解碼結果不是有效 UTF-8 文字")
        }
        TextTransform::UrlEncode => Ok(url_encode(text)),
        TextTransform::UrlDecode => url_decode(text),
        TextTransform::StripLineBreaks => Ok(strip_line_breaks(text)),
        TextTransform::CleanTrackingUrl => clean_tracking_url(text),
        TextTransform::SimpToTrad => Ok(convert_han(text, true)),
        TextTransform::TradToSimp => Ok(convert_han(text, false)),
    }
}

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(B64_TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 { B64_TABLE[((n >> 6) & 0x3f) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64_TABLE[(n & 0x3f) as usize] as char } else { '=' });
    }
    out
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

fn b64_decode(s: &str) -> Result<Vec<u8>, &'static str> {
    let cleaned: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if cleaned.is_empty() {
        return Err("Base64 內容為空");
    }
    let trimmed = cleaned.iter().copied().take_while(|&b| b != b'=').collect::<Vec<u8>>();
    if trimmed.len() % 4 == 1 {
        return Err("Base64 長度無效");
    }
    let mut out = Vec::with_capacity(trimmed.len() * 3 / 4);
    let mut i = 0;
    while i < trimmed.len() {
        let a = b64_val(trimmed[i]).ok_or("包含無效 Base64 字元")? as u32;
        let b = b64_val(*trimmed.get(i + 1).ok_or("Base64 格式不完整")?).ok_or("包含無效 Base64 字元")? as u32;
        out.push(((a << 2) | (b >> 4)) as u8);
        if let Some(&c_byte) = trimmed.get(i + 2) {
            let c = b64_val(c_byte).ok_or("包含無效 Base64 字元")? as u32;
            out.push((((b & 0x0f) << 4) | (c >> 2)) as u8);
            if let Some(&d_byte) = trimmed.get(i + 3) {
                let d = b64_val(d_byte).ok_or("包含無效 Base64 字元")? as u32;
                out.push((((c & 0x03) << 6) | d) as u8);
            }
        }
        i += 4;
    }
    Ok(out)
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn url_decode(s: &str) -> Result<String, &'static str> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((h << 4) | l);
                    i += 3;
                } else {
                    return Err("URL 編碼格式錯誤");
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| "URL 解碼結果不是有效 UTF-8 文字")
}

fn strip_line_breaks(s: &str) -> String {
    let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
    let mut paragraphs = Vec::new();
    let mut cur = Vec::new();
    for line in normalized.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !cur.is_empty() {
                paragraphs.push(cur.join(" "));
                cur.clear();
            }
        } else {
            let collapsed = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
            cur.push(collapsed);
        }
    }
    if !cur.is_empty() {
        paragraphs.push(cur.join(" "));
    }
    paragraphs.join("\n\n")
}

const TRACKING_KEYS: &[&str] = &[
    "fbclid",
    "gclid",
    "dclid",
    "msclkid",
    "mc_cid",
    "mc_eid",
    "si",
    "igsh",
    "igshid",
    "ref_src",
    "ref_url",
    "spm",
    "yclid",
    "_hsenc",
    "_hsmi",
    "mkt_tok",
];

fn is_tracking_param(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.starts_with("utm_") || TRACKING_KEYS.contains(&lower.as_str())
}

fn clean_tracking_url(text: &str) -> Result<String, &'static str> {
    let trimmed = text.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err("不是 http/https 網址");
    }
    let (base_and_q, frag) = match trimmed.split_once('#') {
        Some((a, f)) => (a, Some(f)),
        None => (trimmed, None),
    };
    let (base, query) = match base_and_q.split_once('?') {
        Some((b, q)) => (b, q),
        None => return Ok(trimmed.to_string()),
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| {
            if pair.is_empty() {
                return false;
            }
            let key = pair.split_once('=').map_or(*pair, |(k, _)| k);
            !is_tracking_param(key)
        })
        .collect();
    let mut out = if kept.is_empty() { base.to_string() } else { format!("{}?{}", base, kept.join("&")) };
    if let Some(f) = frag {
        out.push('#');
        out.push_str(f);
    }
    Ok(out)
}

fn convert_han(s: &str, to_trad: bool) -> String {
    s.chars()
        .map(|c| {
            if let Some(&(simp, trad)) = HAN_MAP.iter().find(|&&(sc, tc)| if to_trad { sc == c } else { tc == c }) {
                if to_trad { trad } else { simp }
            } else {
                c
            }
        })
        .collect()
}

const HAN_MAP: &[(char, char)] = &[
    ('万', '萬'), ('与', '與'), ('专', '專'), ('业', '業'), ('丛', '叢'), ('东', '東'), ('丝', '絲'), ('两', '兩'),
    ('严', '嚴'), ('丧', '喪'), ('个', '個'), ('丰', '豐'), ('临', '臨'), ('为', '為'), ('丽', '麗'), ('举', '舉'),
    ('义', '義'), ('乐', '樂'), ('习', '習'), ('乡', '鄉'), ('书', '書'), ('买', '買'), ('乱', '亂'), ('争', '爭'),
    ('于', '於'), ('亏', '虧'), ('云', '雲'), ('亚', '亞'), ('产', '產'), ('亩', '畝'), ('亲', '親'), ('亿', '億'),
    ('仅', '僅'), ('仆', '僕'), ('从', '從'), ('仓', '倉'), ('仪', '儀'), ('们', '們'), ('价', '價'), ('众', '眾'),
    ('优', '優'), ('会', '會'), ('伞', '傘'), ('伟', '偉'), ('传', '傳'), ('伤', '傷'), ('伦', '倫'), ('伪', '偽'),
    ('体', '體'), ('余', '餘'), ('佣', '傭'), ('侠', '俠'), ('侧', '側'), ('侨', '僑'), ('货', '貨'), ('质', '質'),
    ('账', '帳'), ('费', '費'), ('资', '資'), ('赏', '賞'), ('赛', '賽'), ('赞', '贊'), ('赠', '贈'), ('赢', '贏'),
    ('转', '轉'), ('软', '軟'), ('轻', '輕'), ('载', '載'), ('辑', '輯'), ('输', '輸'), ('辆', '輛'), ('辈', '輩'),
    ('辞', '辭'), ('达', '達'), ('过', '過'), ('进', '進'), ('远', '遠'), ('违', '違'), ('连', '連'), ('迟', '遲'),
    ('选', '選'), ('逊', '遜'), ('递', '遞'), ('逻', '邏'), ('遗', '遺'), ('邮', '郵'), ('邻', '鄰'), ('酿', '釀'),
    ('采', '採'), ('释', '釋'), ('里', '裡'), ('钟', '鐘'), ('钢', '鋼'), ('钱', '錢'), ('铁', '鐵'), ('铅', '鉛'),
    ('银', '銀'), ('铺', '鋪'), ('链', '鏈'), ('销', '銷'), ('锁', '鎖'), ('锋', '鋒'), ('错', '錯'), ('锡', '錫'),
    ('键', '鍵'), ('镜', '鏡'), ('长', '長'), ('门', '門'), ('闪', '閃'), ('闭', '閉'), ('问', '問'), ('闲', '閒'),
    ('间', '間'), ('闻', '聞'), ('阀', '閥'), ('阅', '閱'), ('队', '隊'), ('阶', '階'), ('阴', '陰'), ('阵', '陣'),
    ('际', '際'), ('陆', '陸'), ('陈', '陳'), ('险', '險'), ('随', '隨'), ('隐', '隱'), ('难', '難'), ('雾', '霧'),
    ('页', '頁'), ('顶', '頂'), ('项', '項'), ('顺', '順'), ('须', '須'), ('顽', '頑'), ('顾', '顧'), ('顿', '頓'),
    ('预', '預'), ('领', '領'), ('颇', '頗'), ('频', '頻'), ('题', '題'), ('颜', '顏'), ('额', '額'), ('风', '風'),
    ('飞', '飛'), ('饭', '飯'), ('饮', '飲'), ('饰', '飾'), ('饱', '飽'), ('馆', '館'), ('马', '馬'), ('驳', '駁'),
    ('驶', '駛'), ('驾', '駕'), ('验', '驗'), ('骑', '騎'), ('骗', '騙'), ('发', '發'), ('变', '變'), ('后', '後'),
    ('国', '國'), ('图', '圖'), ('圆', '圓'), ('压', '壓'), ('复', '複'), ('声', '聲'), ('处', '處'), ('备', '備'),
    ('头', '頭'), ('奋', '奮'), ('奖', '獎'), ('妇', '婦'), ('妈', '媽'), ('学', '學'), ('宁', '寧'), ('实', '實'),
    ('审', '審'), ('宫', '宮'), ('宽', '寬'), ('宾', '賓'), ('对', '對'), ('导', '導'), ('层', '層'), ('届', '屆'),
    ('属', '屬'), ('岁', '歲'), ('岛', '島'), ('币', '幣'), ('师', '師'), ('带', '帶'), ('帮', '幫'), ('广', '廣'),
    ('庄', '莊'), ('庆', '慶'), ('应', '應'), ('废', '廢'), ('开', '開'), ('异', '異'), ('弃', '棄'), ('张', '張'),
    ('弹', '彈'), ('强', '強'), ('归', '歸'), ('当', '當'), ('录', '錄'), ('彻', '徹'), ('征', '徵'), ('态', '態'),
    ('怀', '懷'), ('怜', '憐'), ('总', '總'), ('恶', '惡'), ('惊', '驚'), ('惨', '慘'), ('惯', '慣'), ('愿', '願'),
    ('戏', '戲'), ('户', '戶'), ('扑', '撲'), ('执', '執'), ('扩', '擴'), ('扫', '掃'), ('扬', '揚'), ('扰', '擾'),
    ('抚', '撫'), ('护', '護'), ('报', '報'), ('拟', '擬'), ('拥', '擁'), ('择', '擇'), ('挂', '掛'), ('挡', '擋'),
    ('挤', '擠'), ('换', '換'), ('据', '據'), ('损', '損'), ('检', '檢'), ('权', '權'), ('条', '條'), ('来', '來'),
    ('杨', '楊'), ('极', '極'), ('构', '構'), ('枪', '槍'), ('枫', '楓'), ('柜', '櫃'), ('标', '標'), ('栈', '棧'),
    ('栏', '欄'), ('树', '樹'), ('样', '樣'), ('桥', '橋'), ('档', '檔'), ('梦', '夢'), ('欢', '歡'), ('历', '歷'),
    ('气', '氣'), ('汉', '漢'), ('污', '汙'), ('沟', '溝'), ('沪', '滬'), ('泪', '淚'), ('泽', '澤'), ('洁', '潔'),
    ('洒', '灑'), ('测', '測'), ('济', '濟'), ('浏', '瀏'), ('涨', '漲'), ('渗', '滲'), ('温', '溫'), ('湾', '灣'),
    ('灭', '滅'), ('灯', '燈'), ('灵', '靈'), ('灾', '災'), ('点', '點'), ('炼', '煉'), ('烦', '煩'), ('烧', '燒'),
    ('热', '熱'), ('爱', '愛'), ('爷', '爺'), ('状', '狀'), ('独', '獨'), ('猎', '獵'), ('猪', '豬'), ('猫', '貓'),
    ('献', '獻'), ('环', '環'), ('现', '現'), ('画', '畫'), ('疯', '瘋'), ('盖', '蓋'), ('盘', '盤'), ('睁', '睜'),
    ('矫', '矯'), ('矿', '礦'), ('码', '碼'), ('确', '確'), ('础', '礎'), ('礼', '禮'), ('离', '離'), ('种', '種'),
    ('积', '積'), ('称', '稱'), ('稳', '穩'), ('穷', '窮'), ('竞', '競'), ('笔', '筆'), ('签', '簽'), ('简', '簡'),
    ('类', '類'), ('紧', '緊'), ('红', '紅'), ('约', '約'), ('级', '級'), ('纪', '紀'), ('纯', '純'), ('纲', '綱'),
    ('纳', '納'), ('纸', '紙'), ('纹', '紋'), ('线', '線'), ('组', '組'), ('细', '細'), ('织', '織'), ('终', '終'),
    ('经', '經'), ('绑', '綁'), ('结', '結'), ('绘', '繪'), ('给', '給'), ('绝', '絕'), ('统', '統'), ('继', '繼'),
    ('续', '續'), ('维', '維'), ('综', '綜'), ('网', '網'), ('置', '置'), ('设', '設'), ('证', '證'), ('词', '詞'),
    ('语', '語'), ('说', '說'), ('请', '請'), ('读', '讀'), ('课', '課'), ('调', '調'), ('谈', '談'), ('负', '負'),
    ('贡', '貢'), ('财', '財'), ('责', '責'), ('贤', '賢'), ('败', '敗'), ('购', '購'), ('贮', '貯'), ('贯', '貫'),
    ('贴', '貼'), ('贵', '貴'), ('贷', '貸'), ('贸', '貿'), ('贺', '賀'), ('贼', '賊'), ('贾', '賈'), ('动', '動'),
    ('务', '務'), ('胜', '勝'), ('劳', '勞'), ('势', '勢'), ('劲', '勁'), ('单', '單'), ('卖', '賣'), ('协', '協'),
    ('华', '華'), ('参', '參'), ('双', '雙'), ('台', '台'), ('号', '號'), ('叶', '葉'), ('听', '聽'), ('响', '響'),
    ('图', '圖'), ('团', '團'), ('围', '圍'), ('园', '園'), ('场', '場'), ('坏', '壞'), ('块', '塊'), ('坚', '堅'),
    ('坛', '壇'), ('坝', '壩'), ('垫', '墊'), ('墙', '牆'), ('增', '增'), ('声', '聲'), ('夏', '夏'), ('多', '多'),
    ('奖', '獎'), ('妇', '婦'), ('孙', '孫'), ('实', '實'), ('宠', '寵'), ('将', '將'), ('导', '導'), ('尝', '嘗'),
    ('电', '電'), ('机', '機'), ('杀', '殺'), ('杂', '雜'), ('来', '來'), ('权', '權'), ('松', '松'), ('板', '板'),
    ('极', '極'), ('构', '構'), ('果', '果'), ('标', '標'), ('树', '樹'), ('校', '校'), ('样', '樣'), ('检', '檢'),
    ('无', '無'), ('旧', '舊'), ('时', '時'), ('显', '顯'), ('晒', '曬'), ('晓', '曉'), ('晕', '暈'), ('暂', '暫'),
    ('术', '術'), ('杂', '雜'), ('楼', '樓'), ('乐', '樂'), ('历', '歷'), ('归', '歸'), ('残', '殘'), ('杀', '殺'),
    ('毕', '畢'), ('没', '沒'), ('汇', '匯'), ('泛', '泛'), ('湾', '灣'), ('源', '源'), ('灯', '燈'), ('点', '點'),
    ('烂', '爛'), ('热', '熱'), ('爱', '愛'), ('爷', '爺'), ('状', '狀'), ('独', '獨'), ('狱', '獄'), ('环', '環'),
    ('现', '現'), ('电', '電'), ('画', '畫'), ('疗', '療'), ('症', '症'), ('发', '發'), ('皱', '皺'), ('盐', '鹽'),
    ('监', '監'), ('盘', '盤'), ('睁', '睜'), ('知', '知'), ('矿', '礦'), ('码', '碼'), ('确', '確'), ('示', '示'),
    ('礼', '禮'), ('种', '種'), ('积', '積'), ('稳', '穩'), ('竞', '競'), ('笔', '筆'), ('筑', '築'), ('签', '簽'),
    ('简', '簡'), ('算', '算'), ('粮', '糧'), ('系', '系'), ('索', '索'), ('紧', '緊'), ('练', '練'), ('组', '組'),
    ('绘', '繪'), ('给', '給'), ('绝', '絕'), ('统', '統'), ('继', '繼'), ('续', '續'), ('维', '維'), ('网', '網'),
    ('置', '置'), ('群', '群'), ('职', '職'), ('联', '聯'), ('肠', '腸'), ('肤', '膚'), ('胜', '勝'), ('脸', '臉'),
    ('脑', '腦'), ('腾', '騰'), ('舍', '捨'), ('舱', '艙'), ('艺', '藝'), ('节', '節'), ('范', '範'), ('药', '藥'),
    ('荣', '榮'), ('获', '獲'), ('蓝', '藍'), ('藏', '藏'), ('虚', '虛'), ('虽', '雖'), ('补', '補'), ('表', '表'),
    ('装', '裝'), ('见', '見'), ('规', '規'), ('视', '視'), ('览', '覽'), ('觉', '覺'), ('触', '觸'), ('订', '訂'),
    ('计', '計'), ('认', '認'), ('讨', '討'), ('让', '讓'), ('训', '訓'), ('议', '議'), ('讯', '訊'), ('记', '記'),
    ('讲', '講'), ('许', '許'), ('论', '論'), ('设', '設'), ('访', '訪'), ('证', '證'), ('评', '評'), ('识', '識'),
    ('诉', '訴'), ('词', '詞'), ('译', '譯'), ('试', '試'), ('诗', '詩'), ('话', '話'), ('诞', '誕'), ('诚', '誠'),
    ('误', '誤'), ('说', '說'), ('请', '請'), ('读', '讀'), ('谁', '誰'), ('课', '課'), ('调', '調'), ('谈', '談'),
    ('谢', '謝'), ('谨', '謹'), ('谱', '譜'), ('跃', '躍'), ('轻', '輕'), ('较', '較'), ('输', '輸'), ('辩', '辯'),
    ('边', '邊'), ('过', '過'), ('运', '運'), ('近', '近'), ('这', '這'), ('进', '進'), ('远', '遠'), ('违', '違'),
    ('连', '連'), ('迟', '遲'), ('适', '適'), ('选', '選'), ('递', '遞'), ('逻', '邏'), ('遗', '遺'), ('还', '還'),
    ('邮', '郵'), ('邻', '鄰'), ('都', '都'), ('酒', '酒'), ('钟', '鐘'), ('钢', '鋼'), ('钱', '錢'), ('铁', '鐵'),
    ('银', '銀'), ('链', '鏈'), ('销', '銷'), ('锁', '鎖'), ('错', '錯'), ('键', '鍵'), ('镜', '鏡'), ('长', '長'),
    ('门', '門'), ('闭', '閉'), ('问', '問'), ('间', '間'), ('闻', '聞'), ('阅', '閱'), ('阳', '陽'), ('阴', '陰'),
    ('阶', '階'), ('际', '際'), ('陆', '陸'), ('险', '險'), ('随', '隨'), ('隐', '隱'), ('难', '難'), ('云', '雲'),
    ('电', '電'), ('雾', '霧'), ('静', '靜'), ('面', '面'), ('响', '響'), ('页', '頁'), ('顶', '頂'), ('项', '項'),
    ('顺', '順'), ('须', '須'), ('顾', '顧'), ('预', '預'), ('领', '領'), ('频', '頻'), ('题', '題'), ('颜', '顏'),
    ('额', '額'), ('风', '風'), ('飞', '飛'), ('食', '食'), ('饭', '飯'), ('饮', '飲'), ('馆', '館'), ('首', '首'),
    ('马', '馬'), ('验', '驗'), ('鱼', '魚'), ('鸡', '雞'), ('麦', '麥'), ('黄', '黃'), ('黑', '黑'), ('齐', '齊'),
    ('網', '網'), ('络', '絡'), ('件', '件'), ('路', '路'), ('传', '傳'),
    ('齿', '齒'), ('龙', '龍'),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pretty_json_and_errors() {
        assert_eq!(transform("{\"a\":1,\"b\":[2,3]}", TextTransform::PrettyJson).unwrap(), "{\n  \"a\": 1,\n  \"b\": [\n    2,\n    3\n  ]\n}");
        assert!(transform("not json", TextTransform::PrettyJson).is_err());
    }

    #[test]
    fn base64_and_url_roundtrip() {
        let sample = "你好 Veyntic! a+b=c";
        let b64 = transform(sample, TextTransform::Base64Encode).unwrap();
        assert_eq!(transform(&b64, TextTransform::Base64Decode).unwrap(), sample);
        let url = transform(sample, TextTransform::UrlEncode).unwrap();
        assert_eq!(transform(&url, TextTransform::UrlDecode).unwrap(), sample);
    }

    #[test]
    fn strip_breaks_and_clean_tracking_url() {
        assert_eq!(transform("hello\n  world\n\nline two\r\nline three", TextTransform::StripLineBreaks).unwrap(), "hello world\n\nline two line three");
        assert_eq!(
            transform("https://example.com/p?id=42&utm_source=x&fbclid=abc#sec", TextTransform::CleanTrackingUrl).unwrap(),
            "https://example.com/p?id=42#sec"
        );
        assert_eq!(transform("https://example.com/?si=123&igsh=xyz", TextTransform::CleanTrackingUrl).unwrap(), "https://example.com/");
        assert!(transform("plain text", TextTransform::CleanTrackingUrl).is_err());
    }

    #[test]
    fn simp_trad_convert() {
        assert_eq!(transform("软件开发与网络传输", TextTransform::SimpToTrad).unwrap(), "軟件開發與網絡傳輸");
        assert_eq!(transform("軟件開發與網絡傳輸", TextTransform::TradToSimp).unwrap(), "软件开发与网络传输");
    }
}
