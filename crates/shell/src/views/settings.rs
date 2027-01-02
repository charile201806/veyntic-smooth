//! Settings. Each page is a list of rows; every change applies at once.
use super::bar::{limit, utc};
use super::welcome::mark;
use crate::state::*;
use crate::ui::*;
use smooth_core::config::*;
use smooth_core::i18n::{english, percent, plural, tr};
use smooth_core::search::mentions;
use smooth_core::tasks::Aside;
use smooth_core::usage::seats;
use smooth_core::{rect, Rect};
use std::rc::Rc;

pub const W: f32 = 880.0;
pub const H: f32 = 620.0;
const NAV: f32 = 216.0;
const ROW_PAD: f32 = 16.0;
const ROW_RADIUS: f32 = 14.0;

fn page(p: Page) -> (char, &'static str) {
    match p {
        Page::General => (g::SETTINGS, tr("General")),
        Page::Look => (g::BRUSH, tr("Appearance")),
        Page::Bar => (g::BAR, tr("Bar")),
        Page::Islands => (g::ISLANDS, tr("Islands")),
        Page::Apps => (g::APPS, tr("Apps and windows")),
        Page::Home => (g::HOME, tr("Home panel")),
        Page::Quick => (g::SLIDERS, tr("Quick settings")),
        Page::Search => (g::SEARCH, tr("Start and search")),
        Page::Alerts => (g::BELL, tr("Notifications")),
        Page::Keys => (g::KEYBOARD, tr("Shortcuts")),
        Page::Ai => (g::BOLT, tr("AI limits")),
        Page::Feeds => (g::GLOBE, tr("Weather and accounts")),
        Page::Privacy => (g::SHIELD, tr("Privacy")),
        Page::Veyntic => (g::LINK, "擴充與規則"),
        Page::Help => (g::INFO, "說明與診斷"),
        Page::About => (g::INFO, tr("About")),
    }
}

pub fn draw(ui: &mut Ui, p: Page) {
    let c = ui.c;
    let mut a = ui.p.area();
    let mut nav = a.cut_left(NAV).inset(12.0, 14.0);
    let mut top = nav.cut_top(46.0);
    top.cut_left(8.0);
    mark(ui, top.cut_left(22.0).center(20.0, 20.0));
    top.cut_left(10.0);
    ui.text(smooth_core::APP, top, 15.0, 600, c.text);
    nav.cut_top(4.0);
    ui.field(nav.cut_top(34.0), Field::Find, tr("Find a setting"), Some(g::SEARCH), 13.0);
    nav.cut_top(8.0);
    let step = (nav.h / Page::ALL.len() as f32).min(38.0);
    let finding = finding(ui.st);
    for x in Page::ALL {
        let r = nav.cut_top(step).inset(0.0, 1.0);
        let on = x == p && !finding;
        let (gl, name) = page(x);
        if on {
            ui.out.ring = Some((r, 12.0));
        }
        ui.spot(r, name, 12.0, Act::Open(What::Settings(x))).role = Role::Radio(on);
        let mut q = r.inset(11.0, 0.0);
        ui.p.icon(gl, q.cut_left(18.0), 15.0, if on { c.accent } else { c.dim });
        q.cut_left(11.0);
        ui.text(name, q, 13.0, if on { 600 } else { 400 }, c.text);
        if x == Page::About && ui.st.update.newer().is_some() {
            ui.p.circle(r.right() - 14.0, r.cy(), 3.5, c.accent);
        }
    }
    ui.p.fill(rect(a.x, a.y + 16.0, 1.0, a.h - 32.0), 0.0, c.line);
    let mut a = a.inset(26.0, 16.0);
    let mut head = a.cut_top(42.0);
    ui.icon_button(head.cut_right(34.0).center(32.0, 32.0), g::CLOSE, tr("Close"), Act::Close);
    ui.text(if finding { tr("Find a setting") } else { page(p).1 }, head, 20.0, 600, c.text);
    a.cut_top(8.0);
    // Measure the page by laying it out without painting.
    let h = 1e5 - fill(ui, rect(0.0, 0.0, a.w, 1e5), true, p);
    if finding && h == 0.0 {
        ui.center(tr("Nothing found"), a.center(a.w, 60.0), 13.5, 400, c.dim);
    }
    ui.out.body = Some((a, h + 12.0));
}

pub fn body(ui: &mut Ui, p: Page) {
    let a = ui.p.area();
    fill(ui, a, false, p);
}

/// Whether something is looked for, instead of a page being shown.
pub fn finding(st: &State) -> bool {
    !st.draft(Field::Find).trim().is_empty()
}
/// The rows of a page, or those of all pages that have to do with what is looked for. Returns the height that is left.
fn fill(ui: &mut Ui, a: Rect, dry: bool, p: Page) -> f32 {
    let mut l = List { ui, a, dry, warn: false, lost: None, find: None };
    if !finding(l.ui.st) {
        rows(&mut l, p);
        return l.a.h;
    }
    for p in Page::ALL {
        l.find = Some(Find { page: Some(p), section: "" });
        rows(&mut l, p);
    }
    l.a.h
}

struct List<'u, 'a, 'p> {
    ui: &'u mut Ui<'a, 'p>,
    a: Rect,
    dry: bool,
    /// What the next row says below its title is a warning.
    warn: bool,
    /// The islands without room on the screen the settings are on, once somebody has asked.
    lost: Option<Vec<Island>>,
    /// Set while only the rows are wanted that have to do with what is looked for.
    find: Option<Find>,
}
struct Find {
    /// Whose name goes above the next row; none once it stands there.
    page: Option<Page>,
    section: &'static str,
}

type Pick<'x> = (&'x str, bool, Change);

impl List<'_, '_, '_> {
    fn section(&mut self, s: &'static str) {
        if let Some(f) = &mut self.find {
            f.section = s;
            return;
        }
        self.a.cut_top(8.0);
        let r = self.a.cut_top(28.0);
        if !self.dry {
            self.ui.text(s, r.inset(4.0, 0.0), 12.5, 600, self.ui.c.dim);
        }
    }
    /// Whether this row has to do with what is looked for. Above the first one of a page goes the name of the page.
    fn wanted(&mut self, title: &str, sub: &str) -> bool {
        let Some(f) = &mut self.find else { return true };
        // Those who read about a setting in English find it in every language.
        let texts = [title, sub, f.section].map(|t| [t, english(t).unwrap_or("")]).concat();
        if !mentions(self.ui.st.draft(Field::Find), &texts) {
            return false;
        }
        if let Some(p) = f.page.take() {
            self.a.cut_top(8.0);
            let r = self.a.cut_top(28.0);
            if !self.dry {
                let (name, c) = (page(p).1, self.ui.c);
                let w = self.ui.p.measure(name, 12.5, 600) + 30.0;
                let r = rect(r.x - 4.0, r.y, w, r.h);
                self.ui.spot(r, name, 9.0, Act::Open(What::Settings(p)));
                self.ui.text(name, r.inset(8.0, 0.0), 12.5, 600, c.dim);
                self.ui.p.icon(g::RIGHT, rect(r.right() - 20.0, r.y, 12.0, r.h), 9.0, c.dim);
            }
        }
        true
    }
    /// Inline controls use the padded content area. A switch uses the entire card.
    fn row(&mut self, title: &str, sub: &str, ctl: f32) -> Option<Rect> {
        self.card(title, sub, ctl).map(|r| r.inset(ROW_PAD, 0.0))
    }
    fn card(&mut self, title: &str, sub: &str, ctl: f32) -> Option<Rect> {
        let warn = std::mem::take(&mut self.warn);
        if !self.wanted(title, sub) {
            return None;
        }
        // Away from its page a row says where it belongs. There is a network island and a symbol for the network.
        let sub = self.find.as_ref().filter(|_| sub.is_empty()).map_or(sub, |f| f.section);
        let r = self.a.cut_top(if sub.is_empty() { 50.0 } else { 62.0 }).inset(0.0, 3.0);
        if self.dry {
            return None;
        }
        let c = self.ui.c;
        self.ui.p.fill(r, ROW_RADIUS, c.card);
        let q = r.inset(ROW_PAD, 0.0);
        let w = q.w - ctl - 14.0;
        if sub.is_empty() {
            self.ui.text(title, rect(q.x, q.y, w, q.h), 13.5, 400, c.text);
        } else {
            self.ui.text(title, rect(q.x, q.y + 9.0, w, 20.0), 13.5, 400, c.text);
            self.ui.text(sub, rect(q.x, q.y + 29.0, w, 18.0), 12.0, 400, if warn { c.warn } else { c.faint });
        }
        Some(r)
    }
    /// What to say about an island on the screen the settings are on: nothing, or that it has no room there.
    fn room(&mut self, i: Island) -> &'static str {
        let ui = &self.ui;
        let factor = (ui.st.cfg.general.size as f32 / 100.0).max(0.5);
        let mut bar_ctx = ui.ctx;
        bar_ctx.w /= factor;
        self.warn = self.lost.get_or_insert_with(|| crate::layout::no_room(ui.st, ui.p.shared(), bar_ctx)).contains(&i);
        if self.warn {
            tr("Not enough room on this screen")
        } else {
            ""
        }
    }
    fn toggle(&mut self, title: &str, sub: &str, on: bool, f: fn(&mut Config)) {
        self.switch(title, sub, on, Act::Set(Rc::new(f)));
    }
    fn switch(&mut self, title: &str, sub: &str, on: bool, act: Act) {
        if let Some(r) = self.card(title, sub, 44.0) {
            self.ui.toggle(r, ROW_PAD, ROW_RADIUS, on, title, act);
        }
    }
    fn pick(&mut self, title: &str, sub: &str, items: &[Pick]) {
        self.choose(title, sub, &items.iter().map(|(l, on, f)| (l.to_string(), *on, Act::Set(f.clone()))).collect::<Vec<_>>());
    }
    fn choose(&mut self, title: &str, sub: &str, items: &[(String, bool, Act)]) {
        let w = items.iter().map(|i| self.ui.p.measure(&i.0, 12.5, 600)).fold(0.0, f32::max) + 26.0;
        let w = (w * items.len() as f32).min((self.a.w - 2.0 * ROW_PAD) * 0.62);
        let Some(q) = self.row(title, sub, w) else { return };
        let r = rect(q.right() - w, q.cy() - 17.0, w, 34.0);
        let from = self.ui.out.spots.len();
        self.ui.segments(r, items);
        // Whoever cannot see the row hears which one it is.
        self.ui.out.spots[from..].iter_mut().for_each(|s| s.detail = title.into());
    }
    /// A choice among many, which opens as a menu under the pointer.
    fn select(&mut self, title: &str, sub: &str, label: &str, widest: f32, menu: Menu) {
        let w = (widest + 68.0).min((self.a.w - 2.0 * ROW_PAD) * 0.5);
        let Some(q) = self.row(title, sub, w) else { return };
        let r = rect(q.right() - w, q.cy() - 16.0, w, 32.0);
        self.ui.p.icon(g::DOWN, rect(r.right() - 30.0, r.y, 20.0, r.h), 12.0, self.ui.c.dim);
        self.ui.button(r.inset(0.0, 0.0), None, label, Kind::Normal, Act::Open(What::Menu(menu))).detail = title.into();
    }
    /// A slider with the number it stands for.
    fn amount(&mut self, title: &str, label: &str, at: f32, slide: Slide) {
        let Some(q) = self.row(title, "", 250.0) else { return };
        self.ui.slider(rect(q.right() - 198.0, q.cy() - 14.0, 132.0, 28.0), at, None, title, slide);
        let color = self.ui.c.text;
        self.ui.right(label, rect(q.right() - 58.0, q.y, 58.0, q.h), 12.5, 400, color);
    }
    fn button(&mut self, title: &str, sub: &str, label: &str, act: Act) {
        let w = self.ui.p.measure(label, 13.0, 600) + 32.0;
        if let Some(q) = self.row(title, sub, w) {
            self.ui.button(rect(q.right() - w, q.cy() - 16.0, w, 32.0), None, label, Kind::Normal, act).detail =
                [title, sub].iter().filter(|s| !s.is_empty()).map(|s| s.to_string()).collect::<Vec<_>>().join(", ");
        }
    }
    fn field(&mut self, title: &str, sub: &str, f: Field, hint: &str) {
        let w = (self.a.w - 2.0 * ROW_PAD) * 0.36;
        if let Some(q) = self.row(title, sub, w) {
            self.ui.field(rect(q.right() - w, q.cy() - 17.0, w, 34.0), f, hint, None, 13.0);
            if let Some(s) = self.ui.out.spots.last_mut() {
                s.detail = title.into();
            }
        }
    }
    fn note(&mut self, s: &str) {
        if self.find.is_some() {
            return;
        }
        let w = self.a.w - 8.0;
        let h = self.ui.p.shared().measure(s, 12.5, 400, Some(w)).1;
        let r = self.a.cut_top(h + 12.0);
        if !self.dry {
            self.ui.para(s, rect(r.x + 4.0, r.y + 4.0, w, h), 12.5, self.ui.c.dim);
        }
    }
}

macro_rules! picks {
    ($cur:expr, $a:ident . $b:ident; $($label:expr => $val:expr),+ $(,)?) => {
        &[$(($label, $cur == $val, Rc::new(|c: &mut Config| c.$a.$b = $val) as Change)),+]
    };
}

/// A way to show the date is called what it looks like today.
pub fn date_name(st: &State, d: DateShows) -> String {
    if d == DateShows::Off {
        tr("Off").into()
    } else {
        st.bar_date(d)
    }
}
pub fn island_name(i: Island) -> &'static str {
    match i {
        Island::Status => tr("Clock and status"),
        Island::Tray => tr("Tray icons"),
        Island::Pill => tr("Pill"),
        Island::Apps => tr("Apps"),
        Island::Search => tr("Search"),
        Island::Memory => tr("Memory"),
        Island::Cpu => tr("Processor"),
        Island::Disk => tr("Disks"),
        Island::Network => tr("Network"),
        Island::Ai => tr("AI limits"),
        Island::Github => "GitHub",
        Island::ScreenTime => tr("Screen time"),
        Island::Wallpaper => tr("Wallpaper"),
        Island::ShowDesktop => tr("Show desktop"),
    }
}

fn rows(l: &mut List, p: Page) {
    match p {
        Page::General => general(l),
        Page::Look => look(l),
        Page::Bar => bar(l),
        Page::Islands => islands(l),
        Page::Apps => apps(l),
        Page::Home => home(l),
        Page::Quick => quick(l),
        Page::Search => search(l),
        Page::Alerts => alerts(l),
        Page::Keys => keys(l),
        Page::Ai => ai(l),
        Page::Feeds => feeds(l),
        Page::Privacy => privacy(l),
        Page::Veyntic => veyntic(l),
        Page::Help => help(l),
        Page::About => about(l),
    }
}

fn general(l: &mut List) {
    let st = l.ui.st;
    let cfg = &st.cfg;
    l.section(tr("Basics"));
    let all = smooth_core::i18n::locales();
    let label = smooth_core::i18n::find(&cfg.general.language).map_or(tr("Auto"), |l| l.name());
    let widest = all.iter().map(|l| l.name()).chain([tr("Auto")]).map(|n| l.ui.p.measure(n, 13.0, 600)).fold(0.0, f32::max);
    l.select(tr("Language"), "", label, widest, Menu::Language);
    l.field(tr("What to call you"), "", Field::Name, st.user.split(' ').next().unwrap_or(""));
    let size = st.size.unwrap_or(cfg.general.size);
    l.amount(tr("Size"), &format!("{size}%"), (size - General::SIZE_MIN) / (General::SIZE_MAX - General::SIZE_MIN), Slide::Size);
    l.pick(tr("Clock"), "", picks!(cfg.general.clock, general.clock; tr("Automatic") => Clock::Auto, tr("24 h") => Clock::H24, tr("12 h") => Clock::H12));
    l.toggle(tr("Week starts on Monday"), "", cfg.general.week_starts_monday, |c| c.general.week_starts_monday ^= true);
    l.section("Windows");
    if !st.installed {
        l.button(tr("Install Smooth"), tr("Copies it to your programs and adds it to Start and to Installed apps"), tr("Install"), Act::Install);
    }
    l.switch(tr("Start with Windows"), "", st.autostart, Act::Autostart(!st.autostart));
    l.toggle(tr("Replace the taskbar"), tr("The Windows taskbar hides while this runs"), cfg.general.replace_taskbar, |c| c.general.replace_taskbar ^= true);
    l.toggle(tr("Step aside for games"), tr("Hides the bar in full-screen games. Win and Alt+Tab follow your shortcut settings"), cfg.games.step_aside, |c| c.games.step_aside ^= true);
}

fn look(l: &mut List) {
    let st = l.ui.st;
    let cfg = &st.cfg;
    l.section(tr("Glass"));
    l.pick(tr("Theme"), "", picks!(cfg.look.theme, look.theme; tr("Dark") => Theme::Dark, tr("Light") => Theme::Light, tr("Like Windows") => Theme::Auto));
    l.pick(
        tr("Background"),
        "「液態玻璃」呈現清透即時模糊、色彩增強與雙角度菲涅耳高光邊框",
        picks!(cfg.look.glass, look.glass; "液態玻璃" => Glass::Liquid, tr("Live") => Glass::Live, tr("Wallpaper") => Glass::Wallpaper, tr("Solid") => Glass::Solid),
    );
    if cfg.look.glass == Glass::Liquid && !st.look.transparency {
        l.button(
            "Windows 透明效果目前為關閉",
            "因此液態玻璃會折射「桌面桌布」顏色；開啟 Windows 透明效果後即可即時折射後方視窗",
            "開啟透明效果",
            Act::Url("ms-settings:colors".into()),
        );
    }
    if let Some(q) = l.row(tr("Tint"), tr("How strongly the glass is coloured"), 230.0) {
        let r = rect(q.right() - 220.0, q.cy() - 15.0, 220.0, 30.0);
        l.ui.slider(r, (cfg.look.tint - 0.3) / 0.65, None, tr("Tint"), Slide::Tint);
    }
    accent(l);
    l.field(tr("Typeface"), tr("Name of an installed font; empty for the system one"), Field::Font, "Segoe UI");
    l.section(tr("Motion"));
    l.pick(tr("Character"), "", picks!(cfg.look.style, look.style; tr("Springy") => MotionStyle::Springy, tr("Calm") => MotionStyle::Calm));
    l.pick(tr("Speed"), "", picks!(cfg.look.speed, look.speed; tr("Relaxed") => MotionSpeed::Relaxed, tr("Normal") => MotionSpeed::Normal, tr("Snappy") => MotionSpeed::Snappy));
    l.toggle(tr("Scroll long titles"), "", cfg.look.marquee, |c| c.look.marquee ^= true);
    l.toggle(tr("Colour from the album cover"), "", cfg.look.album_colour, |c| c.look.album_colour ^= true);
    if !st.look.animations {
        l.note(tr("Animation effects are switched off in Windows, so everything appears at once here too."));
    }
    let ext = &st.ext;
    l.section("主題配色包與自訂膠囊徽章");
    l.choose(
        "主題配色匯出／匯入（JSON）",
        "一鍵複製目前 Look 配色 JSON 或從剪貼簿套用分享配色",
        &[
            ("匯出 JSON".to_string(), false, Act::Ext(ExtAct::ExportThemeJson)),
            ("匯入 JSON".to_string(), false, Act::Ext(ExtAct::ImportThemeJson)),
        ],
    );
    l.choose(
        "自訂工作列閒置膠囊左側徽章",
        ext.custom_pill_badge_path.as_deref().unwrap_or("目前使用預設圓點（支援 PNG / ICO）"),
        &[
            ("選擇圖示".to_string(), false, Act::Ext(ExtAct::PickCustomPillBadge)),
            ("恢復預設".to_string(), false, Act::Ext(ExtAct::ClearCustomPillBadge)),
        ],
    );
    if ext.config_undo_count > 0 {
        l.button(
            "復原上一步設定變更",
            &format!("記憶體保留最近 {} 筆快照", ext.config_undo_count),
            "復原",
            Act::Ext(ExtAct::UndoConfigChange),
        );
    }
}

/// The choice of the screen that the rest of the page is about, if it is one alone. What is looked for is found among the
/// settings for all of them.
fn only(l: &mut List) -> Option<String> {
    let st = l.ui.st;
    if st.choice().is_empty() {
        return None;
    }
    let widest = st.choice().iter().map(|d| d.name.as_str()).chain([tr("All screens")]).map(|n| l.ui.p.measure(n, 13.0, 600)).fold(0.0, f32::max);
    l.select(tr("Settings for"), "", st.only().map_or(tr("All screens"), |d| &d.name), widest, Menu::Screens);
    st.only().filter(|_| l.find.is_none()).map(|d| d.key.clone())
}
/// Whether that screen has a bar. Returns what it is now.
fn has_bar(l: &mut List, key: &str) -> bool {
    let st = l.ui.st;
    let all: Vec<String> = st.displays.iter().map(|d| d.key.clone()).collect();
    let bars = st.cfg.bar.bars(&all.iter().map(|k| k.as_str()).collect::<Vec<_>>());
    let on = bars.iter().any(|n| all[*n] == key);
    let screen = key.to_owned();
    let toggle = Act::Set(Rc::new(move |c| c.bar.toggle_screen(&screen, &all.iter().map(|k| k.as_str()).collect::<Vec<_>>())));
    l.switch(tr("Bar on this screen"), if on && bars.len() == 1 { tr("One screen always keeps its bar") } else { "" }, on, toggle);
    on
}
fn hiding(l: &mut List, now: Hide, set: impl Fn(Hide) -> Change) {
    let items = [(tr("Never"), Hide::Never), (tr("When in the way"), Hide::Covered), (tr("Always"), Hide::Always)];
    l.pick(tr("Hide by itself"), tr("Touch the screen edge to bring it back"), &items.map(|(name, h)| (name, now == h, set(h))));
}
fn hiding_note(l: &mut List, now: Hide) {
    match now {
        Hide::Never => {}
        Hide::Covered => l.note(tr("The bar leaves while a window reaches it. The pill still comes out for notifications, codes and the volume.")),
        Hide::Always => l.note(tr("The pill still comes out for notifications, codes and the volume.")),
    }
}

fn bar(l: &mut List) {
    let st = l.ui.st;
    let cfg = &st.cfg;
    if let Some(key) = only(l) {
        if has_bar(l, &key) {
            let (now, all) = (cfg.bar.hide_on(&key), cfg.bar.hide);
            // What is like on the other screens goes on following them.
            hiding(l, now, |h| {
                let key = key.clone();
                Rc::new(move |c: &mut Config| c.bar.on_screen(&key, |s| s.hide = (h != all).then_some(h)))
            });
            hiding_note(l, now);
        }
        return;
    }
    l.section(tr("Position"));
    l.pick(tr("Place on the screen"), "", picks!(cfg.bar.edge, bar.edge; tr("Bottom") => Edge::Bottom, tr("Top") => Edge::Top));
    l.amount(tr("Distance from the edge"), &format!("{} px", cfg.bar.distance as u32), cfg.bar.distance / Bar::DISTANCE_MAX, Slide::Distance);
    l.toggle(tr("On every screen"), "", cfg.bar.all_screens, |c| c.bar.all_screens ^= true);
    if cfg.bar.all_screens {
        l.pick(
            tr("Open apps"),
            tr("On the bar of each screen"),
            picks!(cfg.bar.apps_on, bar.apps_on; tr("All") => AppsOn::Everywhere, tr("All on main") => AppsOn::MainAndOwn, tr("Only its own") => AppsOn::Own),
        );
    }
    hiding(l, cfg.bar.hide, |h| Rc::new(move |c: &mut Config| c.bar.hide = h));
    if cfg.bar.hide == Hide::Never {
        l.toggle(tr("Keep space for the bar"), tr("Maximised windows end above it"), cfg.bar.reserve_space, |c| c.bar.reserve_space ^= true);
    }
    hiding_note(l, cfg.bar.hide);
    if cfg.bar.hide != Hide::Never || st.choice().iter().any(|d| cfg.bar.hide_on(&d.key) != Hide::Never) {
        l.toggle(tr("Thin line while hidden"), tr("Shows where the bar comes out, and turns amber when a program wants you"), cfg.bar.line, |c| c.bar.line ^= true);
    }
    l.section(tr("Layout"));
    let layout = |to: Layout| -> Change { Rc::new(move |c: &mut Config| c.bar.arrange(to)) };
    let now = cfg.bar.layout();
    l.pick(tr("Islands"), "", &[(tr("Middle"), Layout::Middle), (tr("As in Windows"), Layout::Windows)].map(|(name, to)| (name, now == Some(to), layout(to))));
    l.pick(
        tr("Background behind the bar"),
        tr("One strip of glass from side to side"),
        picks!(cfg.bar.backing, bar.backing; tr("Off") => Backing::Off, tr("When maximised") => Backing::Filled, tr("Always") => Backing::Always),
    );
    l.toggle(tr("Lock the layout"), tr("Islands and apps stay where they are"), cfg.bar.locked, |c| c.bar.locked ^= true);
    l.button(tr("Reset the layout"), tr("The islands you see at the start come back to their places"), tr("Reset"), Act::Set(Rc::new(|c| c.bar.reset_layout())));
    l.toggle(tr("Floating panels"), tr("Open panels without moving the icons on the bar"), cfg.bar.floating_panels, |c| c.bar.floating_panels ^= true);
}

fn islands(l: &mut List) {
    let st = l.ui.st;
    let cfg = &st.cfg;
    if let Some(key) = only(l) {
        if !has_bar(l, &key) {
            return;
        }
        l.section(tr("On the bar of this screen"));
        for i in cfg.bar.islands().filter(|i| *i != Island::Pill && (*i != Island::Tray || !cfg.bar.tray_pins.is_empty())) {
            let (on, key) = (cfg.bar.is_on(i, &key), key.clone());
            let act = Act::Set(Rc::new(move |c: &mut Config| {
                c.bar.on_screen(&key, |s| {
                    s.without.retain(|x| *x != i);
                    s.without.extend(on.then_some(i));
                })
            }));
            let here = st.only().is_some_and(|d| d.monitor == l.ui.ctx.monitor);
            let sub = if here { l.room(i) } else { "" };
            l.switch(island_name(i), sub, on, act);
        }
        return;
    }
    l.section(tr("On the bar"));
    if !cfg.bar.locked {
        l.note(tr("Drag islands along the bar to arrange them."));
    }
    for i in Island::ALL.iter().copied() {
        let now = cfg.bar.zone(i);
        let places = [(tr("Off"), None), (tr("Left"), Some(Zone::Left)), (tr("Middle"), Some(Zone::Middle)), (tr("Right"), Some(Zone::Right))];
        // The tray is there as soon as something is pinned to it.
        let places = places.iter().filter(|p| p.1.is_some() || !i.fixed() && i != Island::Tray);
        let places: Vec<_> = places
            .map(|(name, z)| {
                (*name, now == *z, {
                    let z = *z;
                    Rc::new(move |c: &mut Config| c.bar.put(i, z)) as Change
                })
            })
            .collect();
        match i {
            Island::Tray if cfg.bar.tray_pins.is_empty() => {}
            _ => {
                let sub = l.room(i);
                l.pick(island_name(i), sub, &places)
            }
        }
        if i == Island::Disk && now.is_some() {
            l.pick(tr("On the disk island"), "", picks!(cfg.bar.disk, bar.disk; tr("Free space") => DiskShows::Free, tr("Activity") => DiskShows::Activity));
        }
    }
    l.button(tr("Tray icons"), "", tr("Choose"), Act::Open(What::Quick(Quick::Tray)));
    l.section(island_name(Island::Status));
    let symbol = |l: &mut List, name: &str, s: Symbol| {
        let on = cfg.status.shows(s);
        l.switch(name, "", on, Act::Set(Rc::new(move |c| c.status.show(s, !on))));
    };
    let clock = cfg.status.shows(Symbol::Clock);
    symbol(l, tr("Clock"), Symbol::Clock);
    if clock {
        l.toggle(tr("Show seconds"), "", cfg.status.seconds, |c| c.status.seconds ^= true);
    }
    let widest = DateShows::ALL.iter().map(|d| l.ui.p.measure(&date_name(st, *d), 13.0, 600)).fold(0.0, f32::max);
    l.select(tr("Date"), "", &date_name(st, cfg.status.date), widest, Menu::Date);
    if clock && cfg.status.date != DateShows::Off {
        l.toggle(tr("Date below the time"), "", cfg.status.two_lines, |c| c.status.two_lines ^= true);
    }
    if cfg.weather.town.is_some() {
        symbol(l, tr("Weather"), Symbol::Weather);
    }
    symbol(l, tr("Network"), Symbol::Network);
    symbol(l, tr("Sound"), Symbol::Sound);
    if st.battery.is_some() {
        symbol(l, tr("Battery"), Symbol::Battery);
        if cfg.status.shows(Symbol::Battery) {
            l.pick(
                tr("Battery percentage"),
                &tr("Low is {} or less").replace("{}", &percent(Status::LOW)),
                picks!(cfg.status.battery_percent, status.battery_percent; tr("Always") => Percentage::Always, tr("When low") => Percentage::Low, tr("Never") => Percentage::Never),
            );
        }
    }
    if st.net.bluetooth.is_some() {
        l.toggle(tr("Batteries of devices"), tr("A small ring for each one that is connected over Bluetooth"), cfg.status.devices, |c| c.status.devices ^= true);
    }
    if !super::bar::opens_quick(st) {
        l.note(tr("Right-click the bar to open the quick settings."));
    }
    symbol(l, tr("Microphone in use"), Symbol::Microphone);
    symbol(l, tr("Camera in use"), Symbol::Camera);
    l.pick(
        tr("Keyboard language"),
        tr("Automatic: when there is more than one"),
        picks!(cfg.status.keyboard, status.keyboard; tr("Automatic") => Shows::Auto, tr("Always") => Shows::Always, tr("Never") => Shows::Never),
    );
    if cfg.status.keyboard != Shows::Never {
        l.toggle(tr("Name it in the pill"), tr("For a moment, when the language changes"), cfg.status.keyboard_pill, |c| c.status.keyboard_pill ^= true);
    }
}

fn apps(l: &mut List) {
    let st = l.ui.st;
    let cfg = &st.cfg;
    l.section(tr("On the bar"));
    l.toggle(tr("Middle-click to close an app"), tr("Closes all its windows instead of opening a new one"), cfg.bar.middle_click_closes, |c| c.bar.middle_click_closes ^= true);
    let size = cfg.bar.icon_size;
    l.amount(tr("App icon size"), &format!("{} px", size as u32), (size - Bar::ICON_SIZE_MIN) / (Bar::ICON_SIZE_MAX - Bar::ICON_SIZE_MIN), Slide::IconSize);
    l.toggle(tr("Magnify icons"), "", cfg.bar.magnify, |c| c.bar.magnify ^= true);
    l.toggle(tr("Show names while pointing"), "", cfg.bar.labels, |c| c.bar.labels ^= true);
    l.toggle(tr("Peek at windows"), tr("Shows a window whole while pointing at its preview"), cfg.bar.peek, |c| c.bar.peek ^= true);
    for id in &cfg.bar.hidden_apps {
        let k = id.clone();
        l.button(&st.app_name(id), tr("Hidden from the bar"), tr("Show again"), Act::Set(Rc::new(move |c| c.bar.hidden_apps.retain(|x| *x != k))));
    }
    // Those that were chosen stay in the list while they are closed, or they could not be switched off.
    let closed = cfg.bar.always_show.iter().filter(|id| !st.left_out.iter().any(|a| a.0 == **id)).map(|id| (id, None));
    let apps: Vec<_> = st.left_out.iter().map(|(id, why)| (id, Some(*why))).chain(closed).collect();
    if !apps.is_empty() {
        l.section(tr("Always show"));
        l.note(tr("Windows of these apps stay out of the bar and Alt+Tab, as in Windows. Switch on the ones you miss."));
    }
    for (id, why) in apps {
        let (k, on) = (id.clone(), cfg.bar.always_show.contains(id));
        let sub = match why {
            Some(Aside::Asked) => tr("Asks to be left out"),
            Some(Aside::ClickThrough) => tr("Lets clicks through"),
            None => "",
        };
        l.switch(&st.app_name(id), sub, on, Act::Set(Rc::new(move |c| if on { c.bar.always_show.retain(|x| *x != k) } else { c.bar.always_show.push(k.clone()) })));
    }
}

fn home(l: &mut List) {
    let st = l.ui.st;
    let cfg = &st.cfg;
    l.section(tr("What the pill opens"));
    l.toggle(tr("Music"), "", cfg.home.media, |c| c.home.media ^= true);
    l.toggle(tr("Timer and focus"), "", cfg.home.timer, |c| c.home.timer ^= true);
    l.toggle(tr("Stash"), tr("Remembers what you copied"), cfg.home.stash, |c| c.home.stash ^= true);
    l.toggle(tr("To do"), "", cfg.home.todo, |c| c.home.todo ^= true);
    l.toggle(tr("Notifications"), "", cfg.home.notifications, |c| c.home.notifications ^= true);
    l.toggle(tr("Calendar"), "", cfg.home.calendar, |c| c.home.calendar ^= true);
    l.section(tr("Music"));
    l.toggle(tr("Show new songs in the pill"), tr("For a moment, also while it shows something else"), cfg.home.new_songs, |c| c.home.new_songs ^= true);
    l.switch(
        "播放音樂即時同步歌詞",
        "優先接收瀏覽器推送，否則自動查詢免費 LRCLIB（顯示於媒體膠囊副標與媒體卡）",
        st.ext.music_lyrics_enabled,
        Act::Ext(ExtAct::ToggleMusicLyrics),
    );
    l.section(tr("Focus"));
    l.pick(tr("Length"), "", picks!(cfg.home.focus_minutes, home.focus_minutes; "15" => 15, "25" => 25, "45" => 45, "60" => 60, "90" => 90));
}

fn quick(l: &mut List) {
    let st = l.ui.st;
    let there = |t: &Tile, wide| t.wide() == wide && super::quick::useful(st, *t);
    for (wide, title) in [(true, tr("Wide tiles")), (false, tr("Small tiles"))] {
        l.section(title);
        let shown: Vec<Tile> = st.cfg.quick.tiles.iter().copied().filter(|t| there(t, wide)).collect();
        for (i, t) in shown.iter().enumerate() {
            tile(l, *t, Some((i > 0, i + 1 < shown.len())));
        }
        for t in Tile::ALL.iter().filter(|t| there(t, wide) && !shown.contains(t)) {
            tile(l, *t, None);
        }
    }
    l.section(tr("Sliders"));
    l.toggle(tr("Show percentages"), "", st.cfg.quick.percent, |c| c.quick.percent ^= true);
    l.toggle(tr("One brightness slider for all screens"), "", st.cfg.quick.all_screens, |c| c.quick.all_screens ^= true);
    l.toggle(tr("Sound after changing the volume"), "", st.cfg.quick.chime, |c| c.quick.chime ^= true);
}

/// `places`: whether there is another one before and after it, if it is shown.
fn tile(l: &mut List, t: Tile, places: Option<(bool, bool)>) {
    let name = super::quick::tile(t).1;
    let detail = if t == Tile::DarkMode { tr("Of Windows and the apps") } else { "" };
    let Some(r) = l.card(name, detail, 120.0) else { return };
    l.ui.toggle(r, ROW_PAD, ROW_RADIUS, places.is_some(), name, Act::Set(Rc::new(move |c| c.quick.toggle(t))));
    let Some((before, after)) = places else { return };
    let mut a = rect(r.right() - ROW_PAD - 122.0, r.cy() - 16.0, 68.0, 32.0);
    for (there, back, glyph, label) in [(before, true, g::UP, tr("Move up")), (after, false, g::DOWN, tr("Move down"))] {
        let b = a.cut_left(34.0).center(32.0, 32.0);
        if there {
            l.ui.icon_button(b, glyph, label, Act::Set(Rc::new(move |c| c.quick.step(t, back)))).detail = name.into();
        }
    }
}

fn search(l: &mut List) {
    let st = l.ui.st;
    let cfg = &st.cfg;
    l.section(tr("Search"));
    l.pick(tr("Search the web with"), "", picks!(cfg.search.engine, search.engine; "Google" => Engine::Google, "DuckDuckGo" => Engine::DuckDuckGo, "Bing" => Engine::Bing, "Brave" => Engine::Brave));
    l.toggle(tr("Find files"), tr("Uses the index Windows already keeps"), cfg.search.files, |c| c.search.files ^= true);
    l.section(tr("Start"));
    l.toggle(tr("Show recent files"), "", cfg.search.recent, |c| c.search.recent ^= true);
    l.toggle(tr("Show all apps"), tr("Without them only the pinned ones; search still finds everything"), cfg.search.all_apps, |c| c.search.all_apps ^= true);
    l.section(tr("Good to know"));
    l.note(tr("Type a sum to calculate it, “timer 10” to start a timer, “yt”, “gh”, “wiki” or “maps” and a few words to search there."));
}

fn alerts(l: &mut List) {
    let st = l.ui.st;
    let cfg = &st.cfg;
    l.section(tr("Notifications"));
    l.toggle(tr("Do not disturb"), tr("New ones wait quietly in the home panel"), cfg.alerts.do_not_disturb, |c| c.alerts.do_not_disturb ^= true);
    l.toggle(tr("Show in the pill"), "", cfg.alerts.in_pill, |c| c.alerts.in_pill ^= true);
    l.switch(
        "通知膠囊鎖定高度（只變長、不變高）",
        "收到通知時與相鄰工作列島嶼維持等高，僅水平單行拉長顯示摘要",
        cfg.alerts.pill_lock_height_on_notify,
        Act::Ext(ExtAct::TogglePillLockHeight),
    );
    l.switch(
        "隱藏 Windows 原生右下角通知橫幅",
        "不修改登錄檔、不影響通知接收，僅非破壞性隱藏右下角原生彈窗並保留底部膠囊通知",
        st.ext.suppress_windows_toast_banners,
        Act::Ext(ExtAct::ToggleSuppressNativeToast),
    );
    l.pick(tr("For how long"), "", picks!(cfg.alerts.seconds, alerts.seconds; tr("4 s") => 4, tr("6 s") => 6, tr("10 s") => 10, tr("20 s") => 20));
    l.toggle(tr("Offer login codes"), tr("A code from a message is one click from the clipboard"), cfg.alerts.codes, |c| c.alerts.codes ^= true);
    l.toggle(tr("Screenshots"), tr("They wait in the pill for a moment, to be dragged where you need them"), cfg.alerts.shots, |c| c.alerts.shots ^= true);
    l.section("T3 Code");
    l.pick(
        tr("Agents"),
        if st.found.t3.is_some() { tr("The pill tells, a click opens the thread") } else { tr("T3 Code is not on this computer") },
        picks!(cfg.alerts.agents, alerts.agents; tr("Off") => Agents::Off, tr("When needed") => Agents::Needed, tr("Also when done") => Agents::All),
    );
    l.section(tr("From other programs"));
    for id in &cfg.alerts.muted {
        let k = id.clone();
        l.button(&st.app_name(id), tr("Muted"), tr("Unmute"), Act::Set(Rc::new(move |c| c.alerts.muted.retain(|x| *x != k))));
    }
    if st.notes_denied {
        l.button(tr("Windows is not sharing notifications"), tr("Allow access in Windows settings"), tr("Open settings"), Act::Url("ms-settings:privacy-notifications".into()));
    }
    l.button(tr("Windows shows its own banners too"), tr("You can switch them off there"), tr("Open settings"), Act::Url("ms-settings:notifications".into()));
}

fn keys(l: &mut List) {
    let st = l.ui.st;
    let cfg = &st.cfg;
    l.section(tr("Taken over from Windows"));
    l.toggle(tr("Windows key"), tr("Start, Win+1–9, Win+A, Win+N, Win+B, Win+S"), cfg.general.win_key, |c| c.general.win_key ^= true);
    l.toggle("Alt+Tab", tr("Live window switcher; type to filter, Del closes"), cfg.general.alt_tab, |c| c.general.alt_tab ^= true);
    l.toggle(tr("Volume keys"), tr("The pill shows the volume instead of the Windows bubble"), cfg.general.media_keys, |c| c.general.media_keys ^= true);
    l.toggle("Win+V", if cfg.feeds.clipboard { tr("What you copied, with pictures and a search") } else { tr("Needs “Remember what I copy”, under Privacy") }, cfg.general.clips_key, |c| {
        c.general.clips_key ^= true
    });
    l.section(tr("All shortcuts"));
    for (k, t) in [
        ("Win", tr("Start and search")),
        ("Win + 1…9", tr("Open or switch to an app on the bar")),
        ("Win + Shift + 1…9", tr("New window of that app")),
        ("Win + A", tr("Quick settings")),
        ("Win + N", tr("Notifications")),
        ("Win + B", tr("Apps in the background")),
        ("Win + V", tr("What you copied")),
        ("Win + Ctrl + V", tr("Sound")),
        ("Alt + Tab", tr("Switch windows")),
        ("Ctrl + ↵", tr("Open a result as administrator")),
        ("Esc", tr("Close")),
    ] {
        if let Some(q) = l.row(t, "", 190.0) {
            let w = l.ui.p.measure(k, 12.5, 600) + 20.0;
            let r = rect(q.right() - w, q.cy() - 13.0, w, 26.0);
            l.ui.p.fill(r, 8.0, l.ui.c.track);
            l.ui.center(k, r, 12.5, 600, l.ui.c.dim);
        }
    }
    l.note(tr("While a window that runs as administrator is in front, Windows keeps these keys to itself."));
}

fn ai(l: &mut List) {
    let st = l.ui.st;
    let cfg = &st.cfg;
    l.section(tr("Where the numbers come from"));
    match st.found.t3 {
        Some(n) => {
            let sub = format!("{} {}", tr("Found:"), plural(n as u64, "account with limits", "accounts with limits"));
            l.toggle("T3 Code", &sub, cfg.ai.t3, |c| c.ai.t3 ^= true)
        }
        None => {
            l.row("T3 Code", tr("Not on this PC. It knows the limits of all accounts you use in it"), 0.0);
        }
    }
    let (now, sub) = match (cfg.ai.claude, st.claude_ready, st.found.claude) {
        (true, true, _) => (Claude::Code, tr("Connected: limits update while you use it")),
        (true, _, true) => (Claude::App, tr("Claude Code also tells when limits start over")),
        (false, _, true) => (Claude::Off, tr("Nothing is read")),
        _ => (Claude::Off, tr("Reads your limits from Claude Code, never your account")),
    };
    let mut ways = vec![(tr("Off"), Claude::Off), (tr("App"), Claude::App), ("Claude Code", Claude::Code)];
    ways.retain(|w| w.1 != Claude::App || st.found.claude);
    l.choose("Claude", sub, &ways.into_iter().map(|(n, c)| (n.to_string(), now == c, Act::Claude(c))).collect::<Vec<_>>());
    l.toggle("Codex", tr("Reads what it writes down on this PC"), cfg.ai.codex, |c| c.ai.codex ^= true);
    let agy_sub = match &st.ext.antigravity_cli_version {
        Some(v) => format!("已偵測到 agy {v} · 本機手動校準用量（絕不探測未公開連接埠）"),
        None => "本機手動校準 5 小時額度與倒數（支援合併至上方 AI 額度島嶼）".to_string(),
    };
    l.switch("Antigravity", &agy_sub, st.ext.show_antigravity_quota, Act::Ext(ExtAct::ToggleAntigravityQuota));
    if st.ext.show_antigravity_quota {
        l.choose(
            "Antigravity 快速校準用量",
            "點選快速更新已用比例（儲存於 %LOCALAPPDATA%\\VeynticSmooth\\antigravity-quota.json）",
            &[0u32, 25, 50, 75, 90]
                .into_iter()
                .map(|pct| (format!("{pct}%"), st.ext.antigravity_used_pct == pct, Act::Ext(ExtAct::CalibrateAntigravity(pct))))
                .collect::<Vec<_>>(),
        );
        l.button("Antigravity 配額資料檔", "進階使用者可直接編輯各視窗與重設時間", "開啟資料夾", Act::Ext(ExtAct::OpenAntigravityQuotaFile));
    }
    for (i, s) in cfg.ai.sources.iter().enumerate() {
        let name = if s.starts_with("https://") { short_url(s) } else { smooth_platform::util::file_stem(s) };
        let sub = match st.found.own.get(i) {
            Some(0) => tr("No limits in there").to_string(),
            Some(n) => plural(*n as u64, "account with limits", "accounts with limits"),
            None => String::new(),
        };
        let gone = s.clone();
        l.button(&name, &sub, tr("Remove"), Act::Set(Rc::new(move |c| c.ai.sources.retain(|x| *x != gone))));
    }
    l.field(tr("Something else"), tr("A JSON file or an https:// address"), Field::Limits, "C:\\…\\limits.json");
    l.button(tr("Example of such a file"), tr("Any program or script can write one"), tr("Copy"), Act::Copy(EXAMPLE.into()));
    if !st.accounts.is_empty() {
        l.section(tr("Accounts"));
        for (p, seat) in st.accounts.iter().zip(seats(&cfg.ai, &st.accounts)) {
            let used = p.main(cfg.ai.number, utc(st)).map_or(String::new(), |w| limit(&cfg.ai, w.used));
            let sub = if p.maker == p.name { used } else { format!("{}, {used}", p.maker) };
            let to = |s: Seat| -> Change {
                let id = p.id.clone();
                Rc::new(move |c: &mut Config| {
                    c.ai.accounts.insert(id.clone(), s);
                })
            };
            l.pick(&p.name, &sub, &[(tr("On the bar"), Seat::Bar), (tr("In the panel"), Seat::Panel), (tr("Hidden"), Seat::Hidden)].map(|(n, s)| (n, seat == s, to(s))));
        }
    }
    l.section(tr("On the bar"));
    l.pick(
        tr("How much to show"),
        tr("A click always shows everything"),
        picks!(cfg.ai.detail, ai.detail; tr("Only rings") => Detail::Rings, tr("Numbers") => Detail::Numbers, tr("Names too") => Detail::Names),
    );
    l.pick(tr("Numbers and rings show"), "", picks!(cfg.ai.count, ai.count; tr("What is left") => Count::Left, tr("What is used") => Count::Used));
    l.pick(tr("Which limit"), "", picks!(cfg.ai.number, ai.number; tr("The most used") => Number::Fullest, tr("Session") => Number::Session, tr("Week") => Number::Week));
    let on = cfg.bar.zone(Island::Ai).is_some();
    let sub = l.room(Island::Ai);
    l.switch(tr("Show this island"), sub, on, Act::Set(Rc::new(move |c| c.bar.put(Island::Ai, (!on).then_some(Zone::Middle)))));
    l.section(tr("Notifications"));
    l.toggle(tr("Tell me about my limits"), tr("When one is nearly used up, and when it is back"), cfg.ai.warn, |c| c.ai.warn ^= true);
}

fn feeds(l: &mut List) {
    let st = l.ui.st;
    let cfg = &st.cfg;
    l.section(tr("Weather"));
    match &cfg.weather.town {
        Some(t) => l.button(&t.name, &t.region, tr("Remove"), Act::Set(Rc::new(|c| c.weather.town = None))),
        None => {
            l.field(tr("Town"), tr("Weather comes from Open-Meteo once you choose one"), Field::Town, tr("Search for a town"));
            for t in st.towns.iter().take(6) {
                l.button(&t.name, &t.region, tr("Choose"), Act::Town(t.clone()));
            }
        }
    }
    l.pick(tr("Units"), "", picks!(cfg.weather.units, weather.units; "°C" => Units::Celsius, "°F" => Units::Fahrenheit));
    l.section(tr("Calendars"));
    for (i, u) in cfg.feeds.calendars.iter().enumerate() {
        l.button(
            &short_url(u),
            tr("Refreshes every half hour"),
            tr("Remove"),
            Act::Set(Rc::new(move |c| {
                if i < c.feeds.calendars.len() {
                    c.feeds.calendars.remove(i);
                }
            })),
        );
    }
    l.field(tr("Add a calendar"), tr("Private .ics address from Google, Outlook or Apple"), Field::Calendar, "https://…");
    l.section(tr("Accounts"));
    l.field("GitHub", tr("Shows public contributions of this user"), Field::Github, tr("User name"));
}

fn privacy(l: &mut List) {
    let st = l.ui.st;
    let cfg = &st.cfg;
    l.section(tr("What stays here"));
    l.note(tr("There is no account and no tracking. Notes, clipboard and screen time live in one folder on this PC and are never sent anywhere."));
    l.note(tr("Login codes are forgotten when Smooth closes, unless you pin one. Notifications are only read while the home panel, the pill or login codes need them."));
    l.toggle(tr("Remember what I copy"), tr("Passwords from password managers are always skipped"), cfg.feeds.clipboard, |c| c.feeds.clipboard ^= true);
    l.section(tr("What goes online"));
    l.note(tr("GitHub is asked for new versions, unless you switch that off. The rest only if you switch it on: weather (Open-Meteo), calendars at the addresses you add, public contributions from GitHub. Web searches open in your browser."));
    l.button(tr("Your data"), "", tr("Open folder"), Act::Url(smooth_platform::util::data_dir().to_string_lossy().into_owned()));
    l.button(tr("Settings in a file"), tr("For another PC or to be safe. The addresses of your calendars are in it too"), tr("Save…"), Act::KeepSettings);
    l.button(tr("Settings from a file"), tr("Takes the place of what is set now"), tr("Load…"), Act::LoadSettings);
}

fn veyntic(l: &mut List) {
    let st = l.ui.st;
    let cfg = &st.cfg;
    let ext = &st.ext;

    l.section("工作列覆蓋例外軟體");
    l.note("預設覆蓋在視窗上方；當下方名單內的軟體為前景視窗且最大化或與工作列重疊時，僅對該螢幕自動退讓，切換到其他視窗即自動恢復。");
    l.choose(
        "命中例外時的退讓方式",
        "預設滑出底緣隱藏（保留 3px 靠底觸發帶），或選配退至該視窗後方",
        &[
            (
                "自動收合滑出".to_string(),
                ext.non_overlay_mode == NonOverlayModeUi::AutoHideSlideOut,
                Act::Ext(ExtAct::SetNonOverlayMode(NonOverlayModeUi::AutoHideSlideOut)),
            ),
            (
                "退至視窗後方".to_string(),
                ext.non_overlay_mode == NonOverlayModeUi::BehindWindow,
                Act::Ext(ExtAct::SetNonOverlayMode(NonOverlayModeUi::BehindWindow)),
            ),
        ],
    );
    l.field(
        "手動新增例外軟體",
        "輸入執行檔名（例如 code.exe、excel.exe）後按 Enter 加入",
        Field::NonOverlayExe,
        "code.exe",
    );
    for exe in &ext.non_overlay_rules {
        l.button(exe, "命中且重疊時不覆蓋此軟體", "移除", Act::Ext(ExtAct::RemoveNonOverlayExe(exe.clone())));
    }
    l.button(
        "從目前開啟視窗一鍵勾選加入",
        "掃描目前桌面上可見的應用程式視窗",
        "重新掃描",
        Act::Ext(ExtAct::RefreshOpenWindows),
    );
    for (exe, title) in ext.running_window_exes.iter().take(12) {
        let on = ext.non_overlay_rules.iter().any(|r| r.eq_ignore_ascii_case(exe));
        l.switch(exe, title, on, Act::Ext(ExtAct::ToggleNonOverlayExe(exe.clone())));
    }

    l.section("通知膠囊行為");
    l.switch(
        "通知膠囊鎖定高度（只變長、不變高）",
        "收到通知時與相鄰工作列島嶼等高，僅水平拉長顯示單行摘要",
        cfg.alerts.pill_lock_height_on_notify,
        Act::Ext(ExtAct::TogglePillLockHeight),
    );

    l.section("智慧省電保護名單");
    l.note("系統核心、輸入法、防毒、正在發聲的音訊程序、通話軟體與主流瀏覽器皆已內建保護，絕不誤傷降權。");
    l.field(
        "新增自訂保護軟體",
        "輸入永不背景降權的執行檔名（按 Enter 加入）",
        Field::PowerProtectExe,
        "app.exe",
    );
    for exe in &ext.power_protected_exes {
        l.button(exe, "自訂保護名單（永不降權）", "移除", Act::Ext(ExtAct::RemoveProtectedExe(exe.clone())));
    }

    l.section("跨裝置快傳偏好");
    let dir_sub = if ext.transfer_receive_dir.is_empty() {
        "預設：下載資料夾\\VeynticDrop"
    } else {
        ext.transfer_receive_dir.as_str()
    };
    l.button("收檔資料夾路徑", dir_sub, "變更資料夾", Act::Ext(ExtAct::PickReceiveFolder));
    l.field(
        "區網裝置顯示名稱",
        "預設自動帶入本機電腦名稱方便區分多台電腦；可自訂暱稱後按 Enter 即時生效（清空可還原預設）",
        Field::TransferAlias,
        &veyntic_ext::transfer::default_device_name(),
    );
    l.switch(
        "收到 HEIC 照片自動轉為 JPG",
        "手機透過 LocalSend 或掃碼快傳送來的 .heic / .heif 照片自動轉成通用 .jpg（保留正確直橫方向）",
        ext.transfer_convert_heic_to_jpg,
        Act::Ext(ExtAct::ToggleTransferHeicToJpg),
    );

    l.section("即時字幕（Gemini Live）");
    l.field(
        "Gemini API Key",
        if ext.translate_has_api_key { "已使用 Windows DPAPI 加密保存（輸入新值按 Enter 覆寫）" } else { "僅以 Windows DPAPI 加密保存於本機，絕不寫入明文" },
        Field::GeminiApiKey,
        "AIza…",
    );
    if ext.translate_has_api_key {
        l.button("清除已儲存的金鑰", "移除本機 DPAPI 加密金鑰", "清除金鑰", Act::Ext(ExtAct::ClearApiKey));
    }
    l.field(
        "Gemini Live 模型 ID",
        "預設 models/gemini-4-live-translate（按 Enter 儲存）",
        Field::GeminiModel,
        "models/gemini-4-live-translate",
    );

    l.section("版本更新與架構切換");
    l.switch(
        "啟動時自動檢查更新",
        "延遲 8 秒於背景檢查 v3_rust 通道新版（SHA-256 校驗）",
        ext.update_auto_check,
        Act::Ext(ExtAct::ToggleAutoUpdate),
    );
    l.button(
        &format!("目前版本 v{}", veyntic_ext::EXT_VERSION),
        &ext.update_status,
        if ext.update_available_ver.is_some() { "立即更新" } else { "檢查更新" },
        if ext.update_available_ver.is_some() { Act::Ext(ExtAct::ApplyUpdate) } else { Act::Ext(ExtAct::CheckUpdate) },
    );
    l.button(
        "切回 v2 原架構穩定版",
        "若有相容需求，可隨時還原並切換回 v2 動態島穩定版",
        "切回 v2",
        Act::Ext(ExtAct::RollbackToV2),
    );

    l.section("可選項開關（桌面中樞與手勢）");
    l.switch(
        "全域懸浮指令面板（Alt+Space）",
        "隨時叫出置中液態玻璃指令面板，搜尋指令、App、算式換算與快速記筆記",
        ext.command_palette_enabled,
        Act::Ext(ExtAct::TogglePaletteEnabled),
    );
    l.switch(
        "工作列滾輪調音量 / Shift+滾輪切歌",
        "滑鼠停於工作列空白處時，滾輪直接微調音量 2%，按住 Shift 滾輪切換曲目",
        ext.bar_wheel_volume_enabled,
        Act::Ext(ExtAct::ToggleBarWheelVolume),
    );
    l.switch(
        "螢幕四角熱區觸發",
        "停留螢幕四角 250ms 觸發動作（左上指令面板、右上顯示桌面、左下剪貼簿、右下快傳）",
        ext.hot_corners_enabled,
        Act::Ext(ExtAct::ToggleHotCorners),
    );

    l.section("可選項開關（跨裝置快傳進階）");
    l.switch(
        "手機瀏覽器遠端遙控面板（Web Remote）",
        "開啟後於手機 Web Drop 頁面顯示播放/音量/簡報/鎖定遙控鈕（預設關閉以確保安全）",
        ext.web_remote_enabled,
        Act::Ext(ExtAct::ToggleWebRemote),
    );
    l.switch(
        "檔案總管右鍵「以 Veyntic 跨裝置快傳」",
        "僅寫入目前使用者 HKCU 機碼，免管理員權限",
        ext.explorer_context_menu_enabled,
        Act::Ext(ExtAct::ToggleExplorerContextMenu),
    );
    l.switch(
        "剪貼簿截圖快傳 PNG 壓縮",
        "傳輸前最佳化壓縮截圖，節省頻寬",
        ext.transfer_compress_clipboard_png,
        Act::Ext(ExtAct::ToggleCompressClipboardPng),
    );
    let auto_lbl = match ext.transfer_auto_action {
        1 => "自動開啟收檔夾",
        2 => "自動複製檔案路徑",
        _ => "無自動動作",
    };
    l.button(
        "收檔後自動動作",
        &format!("目前設定：{auto_lbl}"),
        "切換",
        Act::Ext(ExtAct::CycleTransferAutoAction),
    );

    l.section("可選項開關（剪貼簿安全與忽略清單）");
    l.switch(
        "剪貼簿機密資料攔截保護",
        "自動偵測 API Key / JWT / 私鑰 / 信用卡號，攔截不寫入歷史紀錄",
        ext.clipboard_secret_guard_enabled,
        Act::Ext(ExtAct::ToggleClipSecretGuard),
    );
    l.switch(
        "偵測機密後 60 秒自動清空系統剪貼簿",
        "啟用後若剪貼簿仍為該筆機密，60 秒後自動清空以防誤貼",
        ext.clipboard_secret_auto_clear,
        Act::Ext(ExtAct::ToggleClipSecretAutoClear),
    );
    l.field(
        "新增剪貼簿忽略來源程式",
        "內建已忽略 KeePass / 1Password / Bitwarden 等，可自訂額外程式（按 Enter 加入）",
        Field::ClipIgnoreExe,
        "vault.exe",
    );
    for exe in &ext.clipboard_ignore_exes {
        l.button(exe, "複製來源來自此程式時略過不記", "移除", Act::Ext(ExtAct::RemoveClipIgnoreExe(exe.clone())));
    }

    l.section("可選項開關（即時字幕進階與會議）");
    l.switch(
        "字幕雙軌混入麥克風收音",
        "建議配戴耳機時開啟，避免喇叭回授嘯叫（預設關閉）",
        ext.translate_mic_mix_enabled,
        Act::Ext(ExtAct::ToggleTranslateMicMix),
    );
    l.switch(
        "懸浮字幕同時顯示原文",
        "關閉時僅顯示譯文，讓畫面更精簡",
        ext.translate_show_original,
        Act::Ext(ExtAct::ToggleTranslateShowOriginal),
    );
    l.choose(
        "懸浮字幕字級",
        &format!("目前 {} px", ext.translate_font_size),
        &[
            ("縮小".to_string(), false, Act::Ext(ExtAct::StepTranslateFontSize(-2))),
            ("放大".to_string(), false, Act::Ext(ExtAct::StepTranslateFontSize(2))),
        ],
    );
    l.choose(
        "懸浮字幕底色透明度",
        &format!("目前 {}", ext.translate_bg_opacity),
        &[
            ("更透明".to_string(), false, Act::Ext(ExtAct::StepTranslateOpacity(-20))),
            ("更不透明".to_string(), false, Act::Ext(ExtAct::StepTranslateOpacity(20))),
        ],
    );
    l.switch(
        "行事曆會議連結一鍵入會膠囊",
        "自動偵測 Meet / Zoom / Teams / Webex 連結並顯示入會按鈕",
        ext.meeting_join_capsule_enabled,
        Act::Ext(ExtAct::ToggleMeetingJoinCapsule),
    );

    l.section("可選項開關（護眼提醒與情境配置檔）");
    l.switch(
        "20-20-20 護眼與久坐提醒",
        "遊戲／全螢幕／勿擾時自動順延，絕不打斷（預設關閉）",
        ext.eye_care_enabled,
        Act::Ext(ExtAct::ToggleEyeCare),
    );
    l.choose(
        "護眼提醒間隔",
        &format!("目前每 {} 分鐘提醒一次", ext.eye_care_interval_mins),
        &[
            ("-5 分".to_string(), false, Act::Ext(ExtAct::StepEyeCareInterval(-5))),
            ("+5 分".to_string(), false, Act::Ext(ExtAct::StepEyeCareInterval(5))),
        ],
    );
    l.switch(
        "依螢幕數量自動切換工作列配置檔",
        "外接／拔除螢幕時自動套用對應情境設定（預設關閉）",
        ext.auto_profile_switch_enabled,
        Act::Ext(ExtAct::ToggleAutoProfileSwitch),
    );
    l.field(
        "儲存目前工作列為情境配置檔",
        "輸入名稱後按 Enter 或點擊下方按鈕儲存至 profiles/",
        Field::ProfileName,
        "office-dual",
    );
    l.button(
        "立即儲存目前配置檔",
        &format!("可用區網卡：{} 張", ext.transfer_available_ips.len()),
        "儲存配置檔",
        Act::Ext(ExtAct::SaveProfileNow),
    );
    for prof in &ext.saved_profiles {
        l.choose(
            prof,
            &format!(
                "已儲存配置檔{}{}",
                if ext.profile_single_screen == *prof { " [單螢幕]" } else { "" },
                if ext.profile_multi_screen == *prof { " [多螢幕]" } else { "" },
            ),
            &[
                ("套用".to_string(), false, Act::Ext(ExtAct::LoadProfile(prof.clone()))),
                ("單螢幕".to_string(), ext.profile_single_screen == *prof, Act::Ext(ExtAct::BindProfileToTopology(prof.clone(), false))),
                ("多螢幕".to_string(), ext.profile_multi_screen == *prof, Act::Ext(ExtAct::BindProfileToTopology(prof.clone(), true))),
                ("刪除".to_string(), false, Act::Ext(ExtAct::DeleteProfile(prof.clone()))),
            ],
        );
    }

    l.section("v3.9.0 新增可選項開關");
    l.switch("剪貼簿一鍵 AI 摘要／翻譯", "於剪貼簿預覽區顯示 AI 按鈕（按需呼叫 Gemini）", ext.clipboard_ai_assist_enabled, Act::Ext(ExtAct::ToggleClipAiAssist));
    l.switch("工作階段時間軸日誌", "完成待辦與計時自動寫入今日 Markdown 工作回顧", ext.worklog_enabled, Act::Ext(ExtAct::ToggleWorklog));
    l.button("匯出今日工作回顧", "複製今日 Markdown 工作誌至剪貼簿", "複製", Act::Ext(ExtAct::ExportTodayWorklog));
    l.switch("會議前 3 分鐘提醒", "從行事曆偵測即將開始的會議並提前膠囊提示", ext.meeting_pre_alert_enabled, Act::Ext(ExtAct::ToggleMeetingPreAlert));
    l.switch("新視窗自動指派副螢幕", "依規則自動將新開啟程式移至指定螢幕", ext.app_monitor_rules_enabled, Act::Ext(ExtAct::ToggleAppMonitorRules));
    l.switch("迷你專輯封面懸浮角標", "播放音樂時顯示可拖曳置頂封面小窗", ext.mini_media_corner_enabled, Act::Ext(ExtAct::ToggleMiniMediaCorner));
    l.switch("麥克風靜音紅點浮窗", "置頂顯示麥克風狀態，點擊一鍵靜音／開啟", ext.mic_indicator_enabled, Act::Ext(ExtAct::ToggleMicIndicator));
    l.switch("耳機電量低於 20% 主動提醒", "藍牙耳機電量跨低門檻時膠囊提醒一次", ext.headset_low_battery_alert_enabled, Act::Ext(ExtAct::ToggleHeadsetLowBatteryAlert));
    l.switch("快傳收檔依副檔名自動分類", "自動分流至 Images / Docs / Archives / Media", ext.transfer_auto_classify_ext, Act::Ext(ExtAct::ToggleTransferAutoClassify));
    l.switch("快傳完成播放系統提示音", "傳輸成功時呼叫 Windows 原生提示音", ext.transfer_sound_enabled, Act::Ext(ExtAct::ToggleTransferSound));
    l.switch("網路斷線／恢復自動膠囊提醒", "僅在連線狀態切換瞬間提示，零輪詢", ext.network_drop_alert_enabled, Act::Ext(ExtAct::ToggleNetworkDropAlert));
    l.switch("依時間自動切換深淺色主題", &format!("亮色 {:02}:00 ／ 深色 {:02}:00", ext.auto_theme_light_hour, ext.auto_theme_dark_hour), ext.auto_theme_schedule_enabled, Act::Ext(ExtAct::ToggleAutoThemeSchedule));
    l.choose(
        "自動主題時段微調",
        &format!("目前亮色 {:02}:00、深色 {:02}:00", ext.auto_theme_light_hour, ext.auto_theme_dark_hour),
        &[
            ("亮色-1h".to_string(), false, Act::Ext(ExtAct::StepAutoThemeHour(true, -1))),
            ("亮色+1h".to_string(), false, Act::Ext(ExtAct::StepAutoThemeHour(true, 1))),
            ("深色-1h".to_string(), false, Act::Ext(ExtAct::StepAutoThemeHour(false, -1))),
            ("深色+1h".to_string(), false, Act::Ext(ExtAct::StepAutoThemeHour(false, 1))),
        ],
    );
    l.switch("低電量（<20%）自動降耗模式", "電池低於 20% 自動簡化毛玻璃，插電自動恢復", ext.low_battery_saver_enabled, Act::Ext(ExtAct::ToggleLowBatterySaver));
    l.switch("台灣農曆／節日倒數膠囊", "離線顯示農曆日期與最近節日倒數", ext.tw_holiday_capsule_enabled, Act::Ext(ExtAct::ToggleTwHolidayCapsule));
    l.switch("插拔電源提示目前智慧省電模式", "切換 AC/DC 時於膠囊顯示目前 EPP 模式", ext.power_change_toast_enabled, Act::Ext(ExtAct::TogglePowerChangeToast));
    l.choose(
        "設定／便利貼／佈局一鍵打包備份",
        "匯出單檔 veyntic-backup.json（嚴格排除 secrets.bin 金鑰）",
        &[
            ("匯出備份".to_string(), false, Act::Ext(ExtAct::ExportBackupBundle)),
            ("還原備份".to_string(), false, Act::Ext(ExtAct::ImportBackupBundle)),
        ],
    );

    l.section("快速收件匣與取色器");
    l.field(
        "快速收件匣筆記（Markdown）",
        "輸入文字按 Enter 立即附加至 Documents\\Veyntic-Inbox.md",
        Field::InboxNote,
        "記下待辦或靈感…",
    );
    let fmt_lbl = match ext.picker_color_format {
        1 => "RGB",
        2 => "HSL",
        3 => "OKLCH",
        _ => "HEX",
    };
    l.button(
        "取色器預設複製格式",
        &format!("目前：{fmt_lbl}（HEX / RGB / HSL / OKLCH）"),
        "切換格式",
        Act::Ext(ExtAct::CycleColorFormat),
    );
}

fn help(l: &mut List) {
    let ext = &l.ui.st.ext;
    l.section("快捷鍵速查表");
    l.note("• Alt + Space：開啟全域懸浮指令面板（指令、定時提醒 10m 關火、qr 文字、算式、note 記筆記）");
    l.note("• Ctrl + Shift + M：切換麥克風靜音｜Ctrl + Alt + B：Boss Key 一鍵隱身／還原｜Ctrl + Alt + J：滑鼠跳下一螢幕");
    l.note("• Win + V：開啟剪貼簿歷史（支援 AI 摘要翻譯、QR 浮窗、智慧合併、轉換與 FIFO 貼上佇列）");
    l.note("• 工作列滾輪：直接微調系統音量 2%｜Shift + 滾輪：上一首／下一首");
    l.note("• 截圖釘選浮窗：左鍵拖曳移動｜滾輪縮放｜Ctrl+滾輪調透明度｜雙擊或右鍵關閉");
    l.note("• 檔案暫存架：將檔案拖進主面板「工具」分頁即可暫存，支援批改名、全傳與拖出");

    l.section("網路延遲與公網 IP 單次診斷（按需觸發）");
    l.choose(
        "按需網路檢測",
        "公網 IP 按鈕將對 api.ipify.org 發送單次 HTTPS 請求",
        &[
            ("區網延遲測速".to_string(), false, Act::Ext(ExtAct::RunLatencyCheck)),
            ("查詢公網 IP".to_string(), false, Act::Ext(ExtAct::FetchPublicIpOnce)),
        ],
    );
    if !ext.latency_report.is_empty() {
        l.note(&format!("延遲：{}", ext.latency_report));
    }
    if !ext.public_ip_report.is_empty() {
        l.note(&format!("公網 IP：{}", ext.public_ip_report));
    }

    l.section("唯讀系統健康診斷");
    l.choose(
        "即時檢測系統環境",
        "僅讀取本機狀態，絕不輸出金鑰或修改系統設定",
        &[
            ("重新掃描".to_string(), false, Act::Ext(ExtAct::RefreshDiagnostics)),
            ("複製報告".to_string(), false, Act::Ext(ExtAct::CopyDiagnostics)),
        ],
    );
    if !ext.diagnostics_report.is_empty() {
        for line in ext.diagnostics_report.lines() {
            l.note(line);
        }
    } else {
        l.note("點擊「重新掃描」以檢視 DPI、螢幕數、OCR 可用性與網卡狀態。");
    }
}

fn about(l: &mut List) {
    let st = l.ui.st;
    let ext = &st.ext;
    l.section(smooth_core::APP);
    let title = format!("{} v{}", smooth_core::APP, veyntic_ext::EXT_VERSION);
    let has_new = ext.update_available_ver.is_some();
    let label = if ext.update_downloading {
        "下載中…"
    } else if ext.update_checking {
        "檢查中…"
    } else if has_new {
        "立即更新"
    } else {
        "檢查更新"
    };
    let act = if has_new {
        Act::Ext(ExtAct::ApplyUpdate)
    } else {
        Act::Ext(ExtAct::CheckUpdate)
    };
    l.button(&title, &ext.update_status, label, act);
    l.switch(
        "啟動時自動檢查更新",
        "延遲 8 秒於背景檢查 v3_rust 通道新版（SHA-256 校驗）",
        ext.update_auto_check,
        Act::Ext(ExtAct::ToggleAutoUpdate),
    );
    l.note("Veyntic 為自由開源軟體（GNU GPLv3），基於開源專案 fursonek/smooth 深度擴充整合。完整修改後原始碼公開於 https://github.com/charile201806/veyntic-smooth。本專案與 Microsoft 無關。");
    l.button(tr("Quit"), tr("The Windows taskbar comes back at once"), tr("Quit"), Act::Quit);
}

/// Limits from anywhere, in the format of `usage::own`.
const EXAMPLE: &str = r#"{"name": "Budget", "windows": [{"label": "Tokens", "used": 40, "of": 200, "resets_at": "2027-02-01", "minutes": 43200}]}"#;

fn accent(l: &mut List) {
    let st = l.ui.st;
    let cur = st.cfg.look.accent.clone();
    let Some(q) = l.row(tr("Accent"), tr("Automatic follows the wallpaper"), 321.0) else { return };
    let c = l.ui.c;
    let choices = ["", "windows", "#7aa2f7", "#a78bfa", "#f472b6", "#fb7185", "#fb923c", "#facc15", "#4ade80", "#2dd4bf"];
    let mut x = q.right();
    for hex in choices.iter().rev() {
        let r = rect(x - 28.0, q.cy() - 13.0, 26.0, 26.0);
        x -= 31.0;
        let letter = match *hex {
            "" => "A",
            "windows" => "W",
            _ => "",
        };
        let own = st.look.accent.filter(|_| *hex == "windows").map(|c| smooth_core::color::readable(smooth_core::color::rgb(c)));
        let col = own.or(smooth_core::color::Color::parse(hex)).unwrap_or(st.accent);
        l.ui.p.circle(r.cx(), r.cy(), 10.0, col);
        if !letter.is_empty() {
            l.ui.center(letter, r, 11.0, 600, smooth_core::color::rgb(0x101014));
        }
        if *hex == cur {
            l.ui.p.ring(r.cx(), r.cy(), 12.6, 1.8, 1.0, c.text, c.text);
        }
        let v = hex.to_string();
        let name = match *hex {
            "" => tr("Automatic"),
            "windows" => tr("As in Windows"),
            _ => hex,
        };
        l.ui.spot(r, name, 13.0, Act::Set(Rc::new(move |c| c.look.accent = v.clone()))).role = Role::Radio(*hex == cur);
    }
}

fn short_url(u: &str) -> String {
    let host = u.split("//").nth(1).unwrap_or(u).split('/').next().unwrap_or(u);
    format!("{host}/…")
}
