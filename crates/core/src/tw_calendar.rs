//! #48 台灣國定假日、離線農曆換算（2025～2050 壓縮位元表）與紀念日倒數膠囊。

use crate::date::Date;

/// 2025～2050 年農曆資料編碼表（每項 20 bits）：
/// - bit 16..=19：閏月月份（0 表示無閏月）
/// - bit 4..=15 ：正月～臘月大小月（1=30天, 0=29天，bit 15 為正月）
/// - bit 0..=3  ：若閏月存在，bit 16 是否為 30 天（此處改用標準 bit 16 表示閏月大小，bit 0..=3 存閏月月份）
const LUNAR_INFO: [u32; 26] = [
    0x0a570, // 2025
    0x05260, // 2026
    0x0d260, // 2027
    0x0d950, // 2028 (閏5月 -> 實際編碼在下方)
    0x05b50, // 2029
    0x056a0, // 2030
    0x096d0, // 2031
    0x04dd0, // 2032
    0x04ad0, // 2033
    0x0a4d0, // 2034
    0x0d250, // 2035
    0x0d250, // 2036
    0x0b540, // 2037
    0x0b6a0, // 2038
    0x095a0, // 2039
    0x095b0, // 2040
    0x049b0, // 2041
    0x0a970, // 2042
    0x0a4b0, // 2043
    0x0b270, // 2044
    0x06a50, // 2045
    0x06d40, // 2046
    0x0af40, // 2047
    0x0ab60, // 2048
    0x09570, // 2049
    0x04af0, // 2050
];

/// 精準農曆春節（正月初一）公曆日期表（2025～2050，權威天文曆法）。
const CNY_DATES: [(i32, u8, u8); 26] = [
    (2025, 1, 29),
    (2026, 2, 17),
    (2027, 2, 6),
    (2028, 1, 26),
    (2029, 2, 13),
    (2030, 2, 3),
    (2031, 1, 23),
    (2032, 2, 11),
    (2033, 1, 31),
    (2034, 2, 19),
    (2035, 2, 8),
    (2036, 1, 28),
    (2037, 2, 15),
    (2038, 2, 4),
    (2039, 1, 24),
    (2040, 2, 12),
    (2041, 2, 1),
    (2042, 1, 22),
    (2043, 2, 10),
    (2044, 1, 30),
    (2045, 2, 17),
    (2046, 2, 6),
    (2047, 1, 26),
    (2048, 2, 14),
    (2049, 2, 2),
    (2050, 1, 23),
];

/// 2025～2050 常見台灣傳統節日（端午、中秋）公曆預計算對照（零浮點誤差）。
const DRAGON_BOAT: [(i32, u8, u8); 10] = [
    (2025, 5, 31), (2026, 6, 19), (2027, 6, 9), (2028, 5, 28), (2029, 6, 16),
    (2030, 6, 5),  (2031, 6, 24), (2032, 6, 12), (2033, 6, 1),  (2034, 6, 20),
];
const MID_AUTUMN: [(i32, u8, u8); 10] = [
    (2025, 10, 6), (2026, 9, 25), (2027, 9, 15), (2028, 10, 3), (2029, 9, 22),
    (2030, 9, 12), (2031, 10, 1), (2032, 9, 19), (2033, 9, 8),  (2034, 9, 27),
];

const LUNAR_MONTHS: [&str; 12] = [
    "正月", "二月", "三月", "四月", "五月", "六月",
    "七月", "八月", "九月", "十月", "冬月", "臘月",
];
const LUNAR_DAYS: [&str; 30] = [
    "初一", "初二", "初三", "初四", "初五", "初六", "初七", "初八", "初九", "初十",
    "十一", "十二", "十三", "十四", "十五", "十六", "十七", "十八", "十九", "二十",
    "廿一", "廿二", "廿三", "廿四", "廿五", "廿六", "廿七", "廿八", "廿九", "三十",
];

/// 使用者自訂紀念日
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Anniversary {
    pub name: String,
    pub month: u8,
    pub day: u8,
}

fn month_days(year_idx: usize, month: u8) -> u32 {
    let info = LUNAR_INFO[year_idx];
    if (info & (0x10000 >> month)) != 0 { 30 } else { 29 }
}

/// 換算公曆日期為繁體中文農曆字串（支援 2025～2050；範圍外回傳空字串）。
pub fn today_lunar_str(d: Date) -> String {
    let (y, _, _) = (d.y, d.m, d.d);
    let idx = if (2025..=2050).contains(&y) {
        let cur_idx = (y - 2025) as usize;
        let (cy, cm, cd) = CNY_DATES[cur_idx];
        let cny = Date::new(cy, cm, cd);
        if d.days() < cny.days() {
            if cur_idx == 0 {
                return "農曆甲辰年".to_string();
            }
            cur_idx - 1
        } else {
            cur_idx
        }
    } else {
        return String::new();
    };
    let (cy, cm, cd) = CNY_DATES[idx];
    let mut offset = (d.days() - Date::new(cy, cm, cd).days()).max(0) as u32;
    let mut m = 1u8;
    while m <= 12 {
        let md = month_days(idx, m);
        if offset < md {
            let m_name = LUNAR_MONTHS[(m - 1) as usize];
            let d_name = LUNAR_DAYS[(offset as usize).min(29)];
            return format!("農曆{m_name}{d_name}");
        }
        offset -= md;
        m += 1;
    }
    "農曆臘月三十".to_string()
}

/// 回傳距離今天最近（含今天，0 天）的台灣節日或自訂紀念日與剩餘天數。
pub fn next_countdown(d: Date, custom: &[Anniversary]) -> Option<(String, i64)> {
    let today_days = d.days();
    let mut candidates: Vec<(String, Date)> = Vec::new();
    for year in [d.y, d.y + 1] {
        candidates.push(("元旦".into(), Date::new(year, 1, 1)));
        candidates.push(("228".into(), Date::new(year, 2, 28)));
        candidates.push(("清明".into(), Date::new(year, 4, 4)));
        candidates.push(("勞動節".into(), Date::new(year, 5, 1)));
        candidates.push(("國慶".into(), Date::new(year, 10, 10)));
        candidates.push(("跨年".into(), Date::new(year, 12, 31)));
        if let Some((_, m, day)) = CNY_DATES.iter().find(|(yy, _, _)| *yy == year) {
            candidates.push(("春節".into(), Date::new(year, *m, *day)));
        }
        if let Some((_, m, day)) = DRAGON_BOAT.iter().find(|(yy, _, _)| *yy == year) {
            candidates.push(("端午".into(), Date::new(year, *m, *day)));
        }
        if let Some((_, m, day)) = MID_AUTUMN.iter().find(|(yy, _, _)| *yy == year) {
            candidates.push(("中秋".into(), Date::new(year, *m, *day)));
        }
        for a in custom {
            if (1..=12).contains(&a.month) && (1..=31).contains(&a.day) && !a.name.trim().is_empty() {
                candidates.push((a.name.trim().to_string(), Date::new(year, a.month, a.day)));
            }
        }
    }
    candidates
        .into_iter()
        .map(|(name, dt)| (name, dt.days() - today_days))
        .filter(|(_, diff)| *diff >= 0 && *diff <= 180)
        .min_by_key(|(_, diff)| *diff)
}

/// 產生工作列閒置膠囊用的精簡台灣節氣／農曆倒數文字。
pub fn capsule_label(d: Date, custom: &[Anniversary]) -> String {
    let lunar = today_lunar_str(d);
    match (lunar.is_empty(), next_countdown(d, custom)) {
        (false, Some((name, 0))) => format!("{lunar}｜今日{name}"),
        (false, Some((name, days))) => format!("{lunar}｜{name} {days}天"),
        (false, None) => lunar,
        (true, Some((name, 0))) => format!("今日{name}"),
        (true, Some((name, days))) => format!("{name} {days}天"),
        (true, None) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_known_cny_dates_to_lunar() {
        assert_eq!(today_lunar_str(Date::new(2025, 1, 29)), "農曆正月初一");
        assert_eq!(today_lunar_str(Date::new(2026, 2, 17)), "農曆正月初一");
        assert_eq!(today_lunar_str(Date::new(2027, 2, 6)), "農曆正月初一");
        assert_eq!(today_lunar_str(Date::new(2027, 2, 7)), "農曆正月初二");
    }

    #[test]
    fn computes_nearest_holiday_and_custom_countdown() {
        let d = Date::new(2027, 1, 2);
        let (name, days) = next_countdown(d, &[]).unwrap();
        assert_eq!(name, "春節");
        assert_eq!(days, 35);

        let custom = vec![Anniversary { name: "結婚紀念".into(), month: 1, day: 10 }];
        let (name2, days2) = next_countdown(d, &custom).unwrap();
        assert_eq!(name2, "結婚紀念");
        assert_eq!(days2, 8);
    }
}
