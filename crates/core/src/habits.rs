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
    /// 目標識別：`app:<id>`、`url:<url_or_path>` 或 `query:<text>`
    pub target: String,
    pub last: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Habits {
    picks: Vec<Pick>,
    recent_queries: Vec<RecentSearch>,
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

    /// 記錄一筆最近搜尋（依 `target` 不分大小寫去重並置頂，保留最多 12 筆）。
    pub fn record_recent(&mut self, title: &str, sub: &str, target: &str, now: i64) {
        let title = title.trim();
        let target = target.trim();
        if title.is_empty() || target.is_empty() || title.len().max(target.len()) > LONGEST {
            return;
        }
        self.recent_queries.retain(|r| !r.target.eq_ignore_ascii_case(target));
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

    /// 取得最近搜尋清單（若尚無新格式紀錄，自動自舊 `picks` 回退轉換）。
    pub fn recent_searches(&self, limit: usize) -> Vec<RecentSearch> {
        if !self.recent_queries.is_empty() {
            return self.recent_queries.iter().take(limit).cloned().collect();
        }
        let mut fallback: Vec<&Pick> = self.picks.iter().collect();
        fallback.sort_by_key(|p| std::cmp::Reverse(p.last));
        let mut out = Vec::new();
        for p in fallback {
            let is_url = p.what.contains(':') || p.what.ends_with(".exe") || p.what.ends_with(".msc");
            let target = if is_url { format!("url:{}", p.what) } else { format!("app:{}", p.what) };
            if out.iter().any(|r: &RecentSearch| r.target.eq_ignore_ascii_case(&target)) {
                continue;
            }
            out.push(RecentSearch {
                title: p.typed.clone(),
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
        let before = self.recent_queries.len();
        self.recent_queries.retain(|r| !r.target.eq_ignore_ascii_case(target));
        if before == 0 {
            let raw = target.strip_prefix("app:").or_else(|| target.strip_prefix("url:")).unwrap_or(target);
            self.picks.retain(|p| !p.what.eq_ignore_ascii_case(raw));
        }
    }

    /// 清空全部最近搜尋。
    pub fn clear_recent(&mut self) {
        self.recent_queries.clear();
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
        // 舊版 picks 回退轉換
        h.learn("powershell", "powershell.exe", 5);
        let fb = h.recent_searches(6);
        assert_eq!(fb.len(), 1);
        assert_eq!(fb[0].target, "url:powershell.exe");

        // 新紀錄去重置頂與上限 12 筆
        for i in 0..15 {
            h.record_recent(&format!("項目{i}"), "應用程式", &format!("app:id{i}"), 100 + i);
        }
        assert_eq!(h.recent_searches(20).len(), MOST_RECENT);
        assert_eq!(h.recent_searches(1)[0].title, "項目14");

        // 重複項目更新時間置頂
        h.record_recent("項目5新", "應用程式", "APP:id5", 999);
        assert_eq!(h.recent_searches(1)[0].title, "項目5新");

        // 單筆移除與清空
        h.remove_recent("app:id5");
        assert!(h.recent_searches(20).iter().all(|r| r.target != "app:id5"));
        h.clear_recent();
        h.picks.clear();
        assert!(h.recent_searches(6).is_empty());
    }
}
