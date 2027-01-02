//! The calculator inside search: `2*(3+4)`, `sqrt(2)`, `15% of 80`.

/// `comma`: the user writes decimals with one, so `1,500` is one and a half. Everybody else means fifteen hundred.
/// `points`: and thousands with points. Where they are parted by spaces, as in Polish or French, `1.500` is one and a half too.
pub fn eval(src: &str, comma: bool, points: bool) -> Option<f64> {
    let s = src.trim().trim_end_matches('=');
    // Names of functions and of mean the same with capitals.
    let s = s.to_lowercase();
    let s = match (comma, points) {
        (false, _) => ungroup(&s, ',', '.'),
        (true, true) => ungroup(&s, '.', ','),
        (true, false) => s,
    };
    let s = s.replace(',', ".").replace('×', "*").replace('÷', "/").replace(" of ", "*").replace(" z ", "*");
    if !s.chars().any(|c| c.is_ascii_digit() || c == 'e') && !s.contains("pi") {
        return None;
    }
    let whole: String = s.split_whitespace().collect();
    // A bare number is not a calculation.
    if whole == "e" || whole.parse::<f64>().is_ok() || !spaced(&s) {
        return None;
    }
    let mut p = P { c: whole.chars().collect(), i: 0, depth: 0 };
    let v = p.sum()?;
    (p.i == p.c.len() && v.is_finite()).then_some(v)
}

/// `5,000` → `5000`. What is not grouped in thousands stays as it is: `1,5`, `0,500`. `part` stands between the thousands,
/// `point` before the decimals.
fn ungroup(s: &str, part: char, point: char) -> String {
    let number = |c: char| c.is_ascii_digit() || matches!(c, ',' | '.');
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find(number) {
        let (before, from) = rest.split_at(at);
        let (n, after) = from.split_at(from.find(|c| !number(c)).unwrap_or(from.len()));
        let whole = n.split(point).next().unwrap_or("");
        let groups: Vec<&str> = whole.split(part).collect();
        let grouped = match groups[..] {
            [first, ref more @ ..] => !more.is_empty() && (1..=3).contains(&first.len()) && !first.starts_with('0') && more.iter().all(|g| g.len() == 3),
            _ => false,
        };
        out += before;
        out += &if grouped { whole.replace(part, "") + &n[whole.len()..] } else { n.to_string() };
        rest = after;
    }
    out + rest
}

/// Between two digits a space can only part thousands: `10 000`, but not `2 3`.
fn spaced(s: &str) -> bool {
    let other = |c: char| !c.is_ascii_digit() && c != '.';
    let words: Vec<&str> = s.split_whitespace().collect();
    words.windows(2).all(|w| {
        let (a, b) = (w[0].rsplit(other).next().unwrap_or(""), w[1].split(other).next().unwrap_or(""));
        a.is_empty() || b.is_empty() || a.len() <= 3 && !a.contains('.') && b.split('.').next().is_some_and(|b| b.len() == 3)
    })
}

/// `comma`: the same as for `eval`, so that a result can be typed or pasted again.
pub fn show(v: f64, comma: bool) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    let s = if v.abs() < 1e-6 {
        // Too many zeros to count, or nothing at all with ten decimals.
        let s = format!("{v:.6e}");
        let (n, power) = s.split_once('e').unwrap_or((&s, "0"));
        format!("{}e{power}", n.trim_end_matches('0').trim_end_matches('.'))
    } else {
        format!("{v:.10}").trim_end_matches('0').trim_end_matches('.').to_string()
    };
    if comma {
        s.replace('.', ",")
    } else {
        s
    }
}

struct P {
    c: Vec<char>,
    i: usize,
    depth: u32,
}

impl P {
    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }
    fn eat(&mut self, c: char) -> bool {
        let ok = self.peek() == Some(c);
        self.i += ok as usize;
        ok
    }
    fn sum(&mut self) -> Option<f64> {
        self.depth += 1;
        if self.depth > 64 {
            return None;
        }
        let mut from = self.i;
        let mut v = self.product()?;
        // As long as there are only percentages they add up by themselves: `5%+5%` is `10%`.
        let mut of_nothing = self.percentage(from);
        let mut largest = v.abs();
        loop {
            let sign = if self.eat('+') {
                1.0
            } else if self.eat('-') {
                -1.0
            } else {
                self.depth -= 1;
                return v.is_finite().then_some(v);
            };
            from = self.i;
            let mut by = self.product()?;
            // `100+10%` is ten percent more, as on every pocket calculator.
            if !self.percentage(from) {
                of_nothing = false;
            } else if !of_nothing {
                by *= v;
            }
            largest = largest.max(by.abs());
            v += sign * by;
            // `1-0.9-0.1` is a hair below zero, only because computers count in halves.
            if v.abs() < largest * 1e-14 {
                // What comes next is compared with nothing: `5-5+1/10^15`.
                (v, largest) = (0.0, 0.0);
            }
        }
    }
    /// Whether what was read since `from` is only a number with `%`.
    fn percentage(&self, from: usize) -> bool {
        matches!(&self.c[from..self.i], [n @ .., '%'] if !n.is_empty() && n.iter().all(|c| c.is_ascii_digit() || *c == '.'))
    }
    fn product(&mut self) -> Option<f64> {
        let mut v = self.unary()?;
        loop {
            if self.eat('*') {
                v *= self.unary()?
            } else if self.eat('/') {
                v /= self.unary()?
            } else if self.peek() == Some('(') {
                v *= self.unary()?
            } else {
                return v.is_finite().then_some(v);
            }
        }
    }
    fn unary(&mut self) -> Option<f64> {
        let mut neg = false;
        while let Some(c @ ('-' | '+')) = self.peek() {
            neg ^= c == '-';
            self.i += 1;
        }
        let v = self.power()?;
        Some(if neg { -v } else { v })
    }
    fn power(&mut self) -> Option<f64> {
        let mut b = self.atom().filter(|v| v.is_finite())?;
        while self.eat('%') {
            b /= 100.0;
        }
        if self.eat('^') {
            self.depth += 1;
            if self.depth > 64 {
                return None;
            }
            b = b.powf(self.unary()?);
            self.depth -= 1;
        }
        b.is_finite().then_some(b)
    }
    fn atom(&mut self) -> Option<f64> {
        if self.eat('(') {
            let v = self.sum()?;
            return self.eat(')').then_some(v);
        }
        let s = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '.') {
            self.i += 1;
        }
        if self.i > s {
            return self.c[s..self.i].iter().collect::<String>().parse().ok();
        }
        while self.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
            self.i += 1;
        }
        let name: String = self.c[s..self.i].iter().collect();
        match name.as_str() {
            "pi" => return Some(std::f64::consts::PI),
            "e" => return Some(std::f64::consts::E),
            _ => {}
        }
        if !self.eat('(') {
            return None;
        }
        let v = self.sum()?;
        if !self.eat(')') {
            return None;
        }
        // The sine of pi is nothing, but pi has more digits than fit here.
        let round = |v: f64| if v.abs() < 1e-15 { 0.0 } else { v };
        Some(match name.as_str() {
            "sqrt" => v.sqrt(),
            "sin" => round(v.sin()),
            "cos" => round(v.cos()),
            "tan" => round(v.tan()),
            "ln" => v.ln(),
            "log" => v.log10(),
            "abs" => v.abs(),
            "round" => v.round(),
            _ => return None,
        })
    }
}

/// 萬用單位、溫度、面積（坪數）、資料量、時區與常見參考匯率換算。
/// 回傳 `(顯示文字, 精簡可複製結果)`。
pub fn convert(src: &str) -> Option<(String, String)> {
    let raw = src.trim();
    if raw.is_empty() || raw.len() > 80 {
        return None;
    }
    let lower = raw.to_ascii_lowercase();

    // 時區查詢：`time tokyo`、`time ny`、`time london`、`time utc`
    if let Some(city) = lower.strip_prefix("time ") {
        let city = city.trim();
        let (label, offset_min) = parse_zone(city)?;
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
        let local_secs = (secs + offset_min as i64 * 60).rem_euclid(86_400);
        let hh = local_secs / 3600;
        let mm = (local_secs % 3600) / 60;
        let sign = if offset_min >= 0 { "+" } else { "-" };
        let abs_h = offset_min.abs() / 60;
        let val = format!("{hh:02}:{mm:02}");
        return Some((format!("{label} 目前 {val} (UTC{sign}{abs_h})"), val));
    }

    // 時間換算：`14:00 pst to tw` / `09:30 est to tpe`
    if let Some((lhs, rhs)) = split_conversion(&lower) {
        if let Some((hh, mm, from_rest)) = parse_hhmm_prefix(lhs.trim()) {
            let (from_lbl, from_off) = parse_zone(from_rest.trim())?;
            let (to_lbl, to_off) = parse_zone(rhs.trim())?;
            let total = hh * 60 + mm - from_off + to_off;
            let day_shift = if total >= 1440 {
                " (+1天)"
            } else if total < 0 {
                " (-1天)"
            } else {
                ""
            };
            let norm = total.rem_euclid(1440);
            let th = norm / 60;
            let tm = norm % 60;
            let val = format!("{th:02}:{tm:02}");
            return Some((format!("{hh:02}:{mm:02} {from_lbl} = {val} {to_lbl}{day_shift}"), val));
        }
    }

    // 數值單位／匯率換算：`100 usd to twd`、`30坪 to m2`、`100 c to f`
    let (lhs, rhs) = split_conversion(&lower)?;
    let (num, from_unit_raw) = split_num_unit(lhs.trim())?;
    let to_unit_raw = rhs.trim();
    if from_unit_raw.is_empty() || to_unit_raw.is_empty() || !num.is_finite() {
        return None;
    }

    // 溫度
    if let (Some(fu), Some(tu)) = (temp_unit(from_unit_raw), temp_unit(to_unit_raw)) {
        if fu == tu {
            return None;
        }
        let c = match fu {
            'c' => num,
            'f' => (num - 32.0) * 5.0 / 9.0,
            'k' => num - 273.15,
            _ => return None,
        };
        let out = match tu {
            'c' => c,
            'f' => c * 9.0 / 5.0 + 32.0,
            'k' => c + 273.15,
            _ => return None,
        };
        let s = fmt_num(out);
        let sym = |ch: char| match ch {
            'c' => "°C",
            'f' => "°F",
            _ => "K",
        };
        return Some((format!("{s} {}", sym(tu)), s));
    }

    // 幣別（參考匯率，以 TWD 為基準）
    if let (Some(fr), Some(tr_rate)) = (currency_to_twd(from_unit_raw), currency_to_twd(to_unit_raw)) {
        if from_unit_raw == to_unit_raw {
            return None;
        }
        let out = num * fr / tr_rate;
        let s = fmt_num_2(out);
        return Some((format!("{s} {}（參考匯率）", to_unit_raw.to_ascii_uppercase()), s));
    }

    // 線性物理單位（長度／重量／容量／面積含台灣坪／資料量）
    let (fc, f_factor) = linear_unit(from_unit_raw)?;
    let (tc, t_factor) = linear_unit(to_unit_raw)?;
    if fc != tc || from_unit_raw == to_unit_raw {
        return None;
    }
    let out = num * f_factor / t_factor;
    let s = fmt_num(out);
    Some((format!("{s} {}", unit_label(to_unit_raw)), s))
}

fn split_conversion(s: &str) -> Option<(&str, &str)> {
    if let Some(idx) = s.find(" to ") {
        return Some((&s[..idx], &s[idx + 4..]));
    }
    if let Some(idx) = s.find(" in ") {
        return Some((&s[..idx], &s[idx + 4..]));
    }
    if let Some(idx) = s.find(" -> ") {
        return Some((&s[..idx], &s[idx + 4..]));
    }
    if let Some(idx) = s.find(" 轉 ") {
        return Some((&s[..idx], &s[idx + " 轉 ".len()..]));
    }
    None
}

fn split_num_unit(s: &str) -> Option<(f64, &str)> {
    let mut end = 0;
    for (i, ch) in s.char_indices() {
        if ch.is_ascii_digit() || ch == '.' || ch == ',' || (i == 0 && (ch == '-' || ch == '+')) {
            end = i + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    let num_str = s[..end].replace(',', "");
    let num: f64 = num_str.parse().ok()?;
    let unit = s[end..].trim();
    Some((num, unit))
}

fn parse_hhmm_prefix(s: &str) -> Option<(i32, i32, &str)> {
    let (time_part, rest) = s.split_once(char::is_whitespace)?;
    let (hs, ms) = time_part.split_once(':')?;
    let hh: i32 = hs.parse().ok()?;
    let mm: i32 = ms.parse().ok()?;
    if !(0..=23).contains(&hh) || !(0..=59).contains(&mm) {
        return None;
    }
    Some((hh, mm, rest))
}

fn parse_zone(z: &str) -> Option<(&'static str, i32)> {
    Some(match z {
        "utc" | "gmt" => ("UTC", 0),
        "tw" | "tpe" | "taipei" | "cst_tw" | "台灣" | "台北" => ("TPE", 480),
        "jp" | "jst" | "tokyo" | "東京" => ("JST", 540),
        "kr" | "kst" | "seoul" | "首爾" => ("KST", 540),
        "sg" | "sgt" | "hk" | "hkt" => ("SGT/HKT", 480),
        "pst" | "la" | "sf" => ("PST", -480),
        "pdt" => ("PDT", -420),
        "est" | "ny" | "nyc" | "紐約" => ("EST", -300),
        "edt" => ("EDT", -240),
        "cst" => ("CST", -360),
        "lon" | "london" | "bst" | "倫敦" => ("LON", 0),
        "cet" | "paris" | "berlin" | "eu" => ("CET", 60),
        "syd" | "sydney" | "aest" => ("SYD", 600),
        _ => return None,
    })
}

fn temp_unit(u: &str) -> Option<char> {
    match u {
        "c" | "°c" | "celsius" | "攝氏" => Some('c'),
        "f" | "°f" | "fahrenheit" | "華氏" => Some('f'),
        "k" | "kelvin" => Some('k'),
        _ => None,
    }
}

fn currency_to_twd(u: &str) -> Option<f64> {
    Some(match u {
        "twd" | "ntd" | "nt" | "台幣" => 1.0,
        "usd" | "us" | "美金" | "美元" => 32.0,
        "jpy" | "yen" | "日幣" | "日圓" => 0.21,
        "eur" | "歐元" => 34.8,
        "gbp" | "英鎊" => 40.5,
        "krw" | "韓元" | "韓幣" => 0.0235,
        "cny" | "rmb" | "人民幣" => 4.42,
        "hkd" | "港幣" => 4.11,
        _ => return None,
    })
}

/// 回傳 `(維度分類代號, 換算為基準單位的倍率)`。
fn linear_unit(u: &str) -> Option<(&'static str, f64)> {
    Some(match u {
        // 長度（基準 m）
        "mm" | "毫米" => ("len", 0.001),
        "cm" | "公分" => ("len", 0.01),
        "m" | "公尺" => ("len", 1.0),
        "km" | "公里" => ("len", 1000.0),
        "in" | "inch" | "inches" | "吋" | "英吋" => ("len", 0.0254),
        "ft" | "feet" | "foot" | "呎" | "英呎" => ("len", 0.3048),
        "yd" | "yard" | "碼" => ("len", 0.9144),
        "mi" | "mile" | "miles" | "英里" => ("len", 1609.344),
        // 重量（基準 g）
        "mg" | "毫克" => ("wt", 0.001),
        "g" | "克" | "公克" => ("wt", 1.0),
        "kg" | "公斤" => ("wt", 1000.0),
        "oz" | "盎司" => ("wt", 28.349_523_125),
        "lb" | "lbs" | "磅" => ("wt", 453.592_37),
        // 容量（基準 ml）
        "ml" | "毫升" => ("vol", 1.0),
        "l" | "liter" | "公升" => ("vol", 1000.0),
        "floz" => ("vol", 29.573_529_562_5),
        "gal" | "gallon" | "加侖" => ("vol", 3785.411_784),
        // 面積（基準 m²）
        "m2" | "sqm" | "平方公尺" => ("area", 1.0),
        "ping" | "坪" => ("area", 3.305_785),
        "sqft" | "ft2" => ("area", 0.092_903_04),
        // 資料量（基準 Byte）
        "b" | "byte" | "bytes" => ("data", 1.0),
        "kb" => ("data", 1_000.0),
        "mb" => ("data", 1_000_000.0),
        "gb" => ("data", 1_000_000_000.0),
        "tb" => ("data", 1_000_000_000_000.0),
        "kib" => ("data", 1024.0),
        "mib" => ("data", 1_048_576.0),
        "gib" => ("data", 1_073_741_824.0),
        _ => return None,
    })
}

fn unit_label(u: &str) -> &str {
    match u {
        "m2" | "sqm" => "m²",
        "ft2" | "sqft" => "ft²",
        "ping" => "坪",
        "kb" => "KB",
        "mb" => "MB",
        "gb" => "GB",
        "tb" => "TB",
        "kib" => "KiB",
        "mib" => "MiB",
        "gib" => "GiB",
        _ => u,
    }
}

fn fmt_num(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 && v.abs() < 1e15 {
        return format!("{:.0}", v.round());
    }
    let s = format!("{v:.6}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn fmt_num_2(v: f64) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn works() {
        let ok = |s: &str, v: &str| assert_eq!(eval(s, false, false).map(|v| show(v, false)).as_deref(), Some(v), "{s}");
        ok("2*(3+4)", "14");
        ok("2+3*4-1", "13");
        ok("-2^2", "-4");
        ok("15% of 80", "12");
        ok("1,5 * 2", "3");
        ok("0.1+0.2", "0.3");
        ok("sqrt(2)*10", "14.1421356237");
        ok("2(3)", "6");
        for (s, v) in [("100+10%", "110"), ("80-25%", "60"), ("100+10%+10%", "121"), ("5%+5%", "0.1"), ("100+10%*2", "100.2"), ("100+(10%)", "100.1"), ("2*(50+10%)", "110")] {
            ok(s, v);
        }
        for (s, v) in [
            ("1/10^12", "1e-12"),
            ("-1/8000000", "-1.25e-7"),
            ("1/1000000", "0.000001"),
            ("100.1-100-0.1", "0"),
            ("(0.1+0.2-0.3)*10", "0"),
            ("cos(pi/2)", "0"),
            ("5-5+1/10^15", "1e-15"),
            ("0*5", "0"),
            ("0*-5", "0"),
        ] {
            ok(s, v);
        }
        for bad in ["42", "disc", "3+", "1/0", "c++", "2026-", "x64"] {
            assert_eq!(eval(bad, false, false), None, "{bad}");
        }
        assert_eq!(eval(&"(".repeat(100_000), false, false), None);
        assert_eq!(eval(&"2^".repeat(100_000), false, false), None);
        ok("2^3^2", "512");
        ok("1-0.9-0.1", "0");
        ok("-sin(pi)", "0");
        ok("ln(e)", "1");
        ok("e*e", "7.3890560989");
        assert_eq!(eval("e", false, false), None);
        ok("10 000 * 2", "20000");
        ok("1 000 000.5+1", "1000001.5");
        ok(" 2 * ( 3 + 4 ) ", "14");
        ok("Sqrt(16)", "4");
        ok("PI-pi", "0");
        ok("15% OF 80", "12");
        for bad in ["7 11", "2026 12", "10 000", "2 3*4", "4*2 3", "1.5 000+1", "1000 000+1"] {
            assert_eq!(eval(bad, false, false), None, "{bad}");
        }
    }
    #[test]
    fn invalid_intermediate_results_cannot_become_answers() {
        for bad in ["1/(1/0)", "sqrt(-1)^0", "1/ln(0)", "1/(10^400)", "1/(10^200*10^200)"] {
            assert_eq!(eval(bad, false, false), None, "{bad}");
        }
        assert_eq!(eval("1/(1/2)", false, false), Some(2.0));
        assert_eq!(eval("(-1)^0", false, false), Some(1.0));
    }
    #[test]
    fn commas() {
        for (s, point, comma) in [
            ("5,000+500", "5500", "505"),
            ("1,234.56*2", "2469.12", ""),
            ("1,000,000+1", "1000001", ""),
            ("1,00,000+1", "", ""),
            ("(2,000+1)*1,000", "2001000", "3"),
            ("1,5 * 2", "3", "3"),
            ("0,500*2", "1", "1"),
            ("1,5000*2", "3", "3"),
            ("1.234,500*2", "", "2469"),
            ("1.000*3", "3", "3000"),
            ("1.234.567+1", "", "1234568"),
            ("0.500*2", "1", "1"),
            ("1.5*2", "3", "3"),
            ("1.00.000+1", "", ""),
            (",500*2", "1", "1"),
        ] {
            assert_eq!(eval(s, false, false).map(|v| show(v, false)).unwrap_or_default(), point, "{s}");
            assert_eq!(eval(s, true, true).map(|v| show(v, false)).unwrap_or_default(), comma, "{s} where decimals have a comma");
        }
        for (s, v) in [("3.141*2", 6.282), ("1.500*2", 3.0), ("1,5*2", 3.0)] {
            assert_eq!(eval(s, true, false), Some(v), "{s} where spaces part thousands");
        }
    }
    #[test]
    fn converts_units_temp_area_data_and_time() {
        assert_eq!(convert("1 km to m").unwrap().1, "1000");
        assert_eq!(convert("100 c to f").unwrap().1, "212");
        assert_eq!(convert("32 f to c").unwrap().1, "0");
        assert_eq!(convert("10 坪 to m2").unwrap().1, "33.05785");
        assert_eq!(convert("1 gib to mib").unwrap().1, "1024");
        assert_eq!(convert("100 usd to twd").unwrap().1, "3200");
        assert_eq!(convert("14:00 pst to tw").unwrap().1, "06:00");
        assert!(convert("time tokyo").unwrap().0.contains("JST"));
        assert_eq!(convert("10 kg to km"), None);
    }
    #[test]
    fn a_result_is_written_like_what_was_typed() {
        for (s, point, comma) in [("3/2", "1.5", "1,5"), ("-1/4", "-0.25", "-0,25"), ("1/8+1000", "1000.125", "1000,125"), ("2*3", "6", "6"), ("1/8000000", "1.25e-7", "1,25e-7")] {
            assert_eq!(eval(s, false, false).map(|v| show(v, false)).as_deref(), Some(point), "{s}");
            let shown = eval(s, true, true).map(|v| show(v, true)).unwrap();
            assert_eq!(shown, comma, "{s} where decimals have a comma");
            assert!(shown.contains('e') || eval(&format!("{shown}*1"), true, true) == eval(s, true, true), "{shown} can be used again");
        }
    }
}
