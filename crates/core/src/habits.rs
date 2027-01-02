//! What was chosen for what was typed, so that the same letters bring the same thing next time.
use crate::search::plain;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Pick {
    typed: String,
    what: String,
    times: u32,
    /// Unix seconds.
    last: i64,
}

/// 仿 Windows 原生搜尋的「最近搜尋」紀錄項目。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentSearch {
    pub title: String,
    #[serde(default)]
    pub sub: String,
    /// 目標識別：`app:<id>` 或 `url:<program_path>`（僅記錄點開的程式，不記錄搜尋關鍵字）。
    pub target: String,
    pub last: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Habits {
    picks: Vec<Pick>,
    recent_queries: Vec<RecentSearch>,
    /// 使用者已手動清空最近搜尋時為 true，避免舊 `picks` 回退復活。
    recent_cleared: bool,
}

/// 判斷是否為網頁或設定協定，而非實際程式。
fn is_non_program_scheme(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("ms-settings:")
        || lower.starts_with("shell:::")
        || lower.starts_with("windowsdefender:")
}

/// 判斷 `target` 是否指向實際點開的程式（`app:` 或 `.exe` / `.msc`）。
fn is_program_target(target: &str) -> bool {
    let Some((scheme, rest)) = target.split_once(':') else {
        return false;
    };
    if scheme.eq_ignore_ascii_case("app") {
        return !rest.trim().is_empty();
    }
    if scheme.eq_ignore_ascii_case("url") {
        if is_non_program_scheme(rest) {
            return false;
        }
        let lower = rest.to_ascii_lowercase();
        return lower.ends_with(".exe") || lower.ends_with(".msc");
    }
    false
}

/// 判斷舊版 `picks.what` 是否為單純的系統工具檔名（如 `control.exe`、`devmgmt.msc`），
/// 避免把含 `{`、`\`、`:`、`!` 的 Windows App AUMID（例如 PowerShell）誤判為 `url:`。
fn is_bare_system_tool(what: &str) -> bool {
    if what.contains('\\') || what.contains('/') || what.contains(':') || what.contains('!') || what.contains('{') {
        return false;
    }
    let lower = what.to_ascii_lowercase();
    lower.ends_with(".exe") || lower.ends_with(".msc")
}

/// 最近搜尋保留上限。
const MOST_RECENT: usize = 12;

/// More than anyone types in earnest; the ones not used for the longest go first.
const MOST: usize = 400;
/// Nobody types more to find an app, and nothing that can be found has a longer name of its own.
const LONGEST: usize = 260;

/// Typed the same way whatever the capitals, accents and spaces.
fn same(typed: &str) -> String {
    typed.split_whitespace().map(plain).collect::<Vec<_>>().join(" ")
}

impl Habits {
    /// `what` was chosen after `typed`.
    pub fn learn(&mut self, typed: &str, what: &str, now: i64) {
        let typed = same(typed);
        if typed.is_empty() || what.is_empty() || typed.len().max(what.len()) > LONGEST {
            return;
        }
        // A change of mind should not have to be repeated as often as the old habit was.
        for p in self.picks.iter_mut().filter(|p| p.typed == typed && p.what != what) {
            p.times = (p.times / 2).min(2);
        }
        self.picks.retain(|p| p.times > 0);
        match self.picks.iter_mut().find(|p| p.typed == typed && p.what == what) {
            Some(p) => (p.times, p.last) = (p.times.saturating_add(1), now),
            None => self.picks.push(Pick { typed, what: what.into(), times: 1, last: now }),
        }
        if self.picks.len() > MOST {
            self.picks.sort_by_key(|p| std::cmp::Reverse(p.last));
            self.picks.truncate(MOST);
        }
    }

    /// How much higher things belong in the results for `typed`. Once is enough to win among names that match
    /// equally well; three times put it above a name that matches better. Half of it while the word is still
    /// being typed, or was typed further than before.
    pub fn lifts(&self, typed: &str) -> HashMap<&str, i32> {
        let typed = same(typed);
        let mut out = HashMap::new();
        if typed.is_empty() {
            return out;
        }
        // What was once chosen for exactly these letters says more than what was chosen for others.
        let exact = self.picks.iter().any(|p| p.typed == typed);
        for p in &self.picks {
            let full = 120 + 90 * (p.times.clamp(1, 3) as i32 - 1);
            let lift = match p.typed == typed {
                true => full,
                false if !exact && (p.typed.starts_with(&typed) || typed.starts_with(&p.typed)) => full / 2,
                false => continue,
            };
            let most = out.entry(p.what.as_str()).or_insert(lift);
            *most = lift.max(*most);
        }
        out
    }

    /// 記錄一筆最近開啟的程式（依 `target` 不分大小寫去重並置頂，保留最多 12 筆）。
    pub fn record_recent(&mut self, title: &str, sub: &str, target: &str, now: i64) {
        let title = title.trim();
        let target = target.trim();
        if !is_program_target(target) || title.is_empty() || target.is_empty() || title.len().max(target.len()) > LONGEST {
            return;
        }
        // 順手清掉先前版本可能殘留的關鍵字或網頁搜尋紀錄。
        self.recent_queries.retain(|r| is_program_target(&r.target) && !r.target.eq_ignore_ascii_case(target));
        self.recent_cleared = false;
        self.recent_queries.insert(
            0,
            RecentSearch {
                title: title.to_string(),
                sub: sub.trim().to_string(),
                target: target.to_string(),
                last: now,
            },
        );
        self.recent_queries.sort_by_key(|r| std::cmp::Reverse(r.last));
        self.recent_queries.truncate(MOST_RECENT);
    }

    /// 檢查最近搜尋紀錄中是否已包含指定 `target`（不分大小寫）。
    pub fn has_recent(&self, target: &str) -> bool {
        self.recent_queries.iter().any(|r| is_program_target(&r.target) && r.target.eq_ignore_ascii_case(target))
    }

    /// 取得最近搜尋點開的程式清單（若尚無新格式紀錄且未清空，自舊 `picks` 回退轉換但不帶入搜尋關鍵字）。
    pub fn recent_searches(&self, limit: usize) -> Vec<RecentSearch> {
        let valid: Vec<RecentSearch> =
            self.recent_queries.iter().filter(|r| is_program_target(&r.target)).cloned().collect();
        if !valid.is_empty() {
            return valid.into_iter().take(limit).collect();
        }
        if self.recent_cleared {
            return Vec::new();
        }
        let mut fallback: Vec<&Pick> = self.picks.iter().collect();
        fallback.sort_by_key(|p| std::cmp::Reverse(p.last));
        let mut out = Vec::new();
        for p in fallback {
            if is_non_program_scheme(&p.what) {
                continue;
            }
            let target = if is_bare_system_tool(&p.what) {
                format!("url:{}", p.what)
            } else {
                format!("app:{}", p.what)
            };
            if out.iter().any(|r: &RecentSearch| r.target.eq_ignore_ascii_case(&target)) {
                continue;
            }
            // 回退項目不塞入 p.typed（使用者關鍵字），由呼叫端解析真實程式名稱。
            out.push(RecentSearch {
                title: String::new(),
                sub: String::new(),
                target,
                last: p.last,
            });
            if out.len() >= limit {
                break;
            }
        }
        out
    }

    /// 移除單筆最近搜尋。
    pub fn remove_recent(&mut self, target: &str) {
        let had_match = self.recent_queries.iter().any(|r| r.target.eq_ignore_ascii_case(target));
        self.recent_queries.retain(|r| is_program_target(&r.target) && !r.target.eq_ignore_ascii_case(target));
        if !had_match {
            let raw = target.strip_prefix("app:").or_else(|| target.strip_prefix("url:")).unwrap_or(target);
            self.picks.retain(|p| !p.what.eq_ignore_ascii_case(raw));
        }
    }

    /// 清空全部最近搜尋（並標記已清空，避免舊 `picks` 回退復活）。
    pub fn clear_recent(&mut self) {
        self.recent_queries.clear();
        self.recent_cleared = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn lift(h: &Habits, typed: &str, what: &str) -> i32 {
        h.lifts(typed).get(what).copied().unwrap_or(0)
    }
    #[test]
    fn what_was_chosen_comes_first_next_time() {
        let mut h = Habits::default();
        assert_eq!(lift(&h, "google", "chrome"), 0);
        h.learn("Google", "chrome", 1);
        assert_eq!((lift(&h, "google", "chrome"), lift(&h, "google", "drive")), (120, 0));
        // Fewer letters or more of them: probably the same wish, but less surely.
        assert_eq!((lift(&h, "goo", "chrome"), lift(&h, "google c", "chrome"), lift(&h, "gimp", "chrome")), (60, 60, 0));
        (2..5).for_each(|t| h.learn(" GOOGLE ", "chrome", t));
        assert_eq!(lift(&h, "google", "chrome"), 300);
    }
    #[test]
    fn a_change_of_mind_wins_soon() {
        let mut h = Habits::default();
        (0..9).for_each(|t| h.learn("co", "code", t));
        h.learn("co", "comet", 10);
        assert!(lift(&h, "co", "code") > lift(&h, "co", "comet"));
        (11..13).for_each(|t| h.learn("co", "comet", t));
        assert!(lift(&h, "co", "comet") > lift(&h, "co", "code"));
        // What was typed otherwise keeps its own answer.
        h.learn("cod", "code", 13);
        assert!(lift(&h, "cod", "code") > lift(&h, "cod", "comet"));
    }
    #[test]
    fn it_does_not_grow_without_end() {
        let mut h = Habits::default();
        (0..MOST as i64 + 50).for_each(|t| h.learn(&format!("q{t}"), "x", t));
        assert_eq!((lift(&h, "q0", "x"), lift(&h, &format!("q{}", MOST + 49), "x")), (0, 120));
        for typed in ["", "  ", &"q".repeat(LONGEST + 1)] {
            h.learn(typed, "x", 999);
        }
        assert_eq!(h.picks.len(), MOST);
        assert!(h.picks.iter().all(|p| p.last < 999));
    }
    #[test]
    fn recent_searches_dedup_cap_remove_clear_and_fallback() {
        let mut h = Habits::default();
        // 舊版 picks 回退：PowerShell AUMID 應歸類為 app: 且不得洩漏搜尋關鍵字
        let ps_id = "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe";
        h.learn("pow", ps_id, 10);
        h.learn("ctrl", "control.exe", 8);
        h.learn("dev", "devmgmt.msc", 7);
        h.learn("disp", "ms-settings:display", 9);
        let fb = h.recent_searches(6);
        assert_eq!(fb.len(), 3);
        assert_eq!(fb[0].target, format!("app:{ps_id}"));
        assert_eq!(fb[0].title, "");
        assert_eq!(fb[1].target, "url:control.exe");
        assert_eq!(fb[1].title, "");
        assert_eq!(fb[2].target, "url:devmgmt.msc");
        assert_eq!(fb[2].title, "");

        // 舊格式殘留的 query: 與網頁搜尋應被過濾，record_recent 也應拒收非程式項目
        h.recent_queries.push(RecentSearch { title: "pow".into(), sub: String::new(), target: "query:pow".into(), last: 50 });
        h.record_recent("關鍵字", "網頁", "query:abc", 60);
        h.record_recent("Google", "網頁", "url:https://example.com", 61);
        assert_eq!(h.recent_searches(6).len(), 3);
        assert_eq!(h.recent_searches(6)[0].target, format!("app:{ps_id}"));

        // 新紀錄去重置頂與上限 12 筆，且清除殘留非程式項目
        for i in 0..15 {
            h.record_recent(&format!("項目{i}"), "應用程式", &format!("app:id{i}"), 100 + i);
        }
        assert_eq!(h.recent_searches(20).len(), MOST_RECENT);
        assert_eq!(h.recent_searches(1)[0].title, "項目14");
        assert!(h.recent_queries.iter().all(|r| !r.target.starts_with("query:")));

        // 重複項目更新時間置頂
        h.record_recent("項目5新", "應用程式", "APP:id5", 999);
        assert_eq!(h.recent_searches(1)[0].title, "項目5新");
        assert!(h.has_recent("app:id5"));

        // 單筆移除與清空（即使 picks 仍有舊紀錄，清空後也不得復活）
        h.remove_recent("app:id5");
        assert!(h.recent_searches(20).iter().all(|r| r.target != "app:id5"));
        h.clear_recent();
        assert!(!h.picks.is_empty());
        assert!(h.recent_searches(6).is_empty());

        // 再次記錄程式後應恢復顯示
        h.record_recent("記事本", "應用程式", "app:notepad", 1000);
        assert_eq!(h.recent_searches(6).len(), 1);
        assert_eq!(h.recent_searches(6)[0].target, "app:notepad");
    }
}
