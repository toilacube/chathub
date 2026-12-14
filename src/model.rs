//! The chat services Chathub knows, their settings, and their live state (unread, asleep, which
//! are on screen). A port of the Qt app's `ServiceModel` with the same rules; settings are saved
//! as they change.

use std::path::Path;

pub use crate::appearance::Choice;
use crate::ini::Ini;

/// Sign-in pages a service may send its login through. They stay inside the service so "Sign
/// in with Google" finishes in the service's own profile.
const AUTH_HOSTS: [&str; 3] = [
    "accounts.google.com",
    "appleid.apple.com",
    "login.microsoftonline.com",
];

/// Unread messages in a service: a number when it gives one, or only a dot when it marks unread
/// without a count. `more` means the count is a floor, as in Zalo's "5+".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unread {
    pub count: u32,
    pub attention: bool,
    pub more: bool,
}

#[derive(Clone, Debug)]
pub struct Spec {
    pub id: &'static str,
    pub name: &'static str,
    pub url: &'static str,
    pub color: &'static str,
    /// Hosts that stay inside the service; any other link opens in the browser.
    pub hosts: &'static [&'static str],
    /// The real desktop app runs inside Chathub instead of a web page.
    pub native: bool,
}

pub fn catalog() -> Vec<Spec> {
    let native = |id, name, color| Spec {
        id,
        name,
        url: "",
        color,
        hosts: &[],
        native: true,
    };
    vec![
        // The desktop apps, running inside Chathub's compositor.
        native("zalo", "Zalo", "#0068FF"),
        native("slack", "Slack", "#611F69"),
        native("telegram", "Telegram", "#229ED9"),
        // No desktop app for Linux: their web apps.
        Spec {
            id: "messenger",
            name: "Messenger",
            url: "https://www.messenger.com/",
            color: "#A033FF",
            // facebook.com is left out: the posts and reels shared in a chat belong in the
            // browser. Signing in (a facebook.com page in Messenger's own window) is unaffected:
            // Chathub sends out only new windows, and refuses only an AI agent's Page.navigate.
            hosts: &["messenger.com"],
            native: false,
        },
        Spec {
            id: "whatsapp",
            name: "WhatsApp",
            url: "https://web.whatsapp.com/",
            color: "#25D366",
            hosts: &["whatsapp.com"],
            native: false,
        },
        // Opens on direct messages. t.co is left out on purpose: its links lead off X.
        Spec {
            id: "x",
            name: "X",
            url: "https://x.com/messages",
            color: "#000000",
            hosts: &["x.com", "twitter.com"],
            native: false,
        },
    ]
}

#[derive(Clone, Debug)]
pub struct Service {
    pub spec: Spec,
    pub enabled: bool,
    pub notifications: bool,
    /// Its new messages go to the inbox.
    pub inbox: bool,
    pub sound: bool,
    pub hibernate: bool,
    pub sleeping: bool,
    pub zoom: f64,
    pub unread: Unread,
    from_title: Unread,
    from_badge: Option<Unread>,
    last_seen_ms: i64,
}

impl Service {
    pub fn badge_text(&self) -> String {
        badge_text(&self.unread)
    }
    pub fn initial(&self) -> String {
        self.spec.name.chars().take(1).collect()
    }
}

/// Reads unread messages from a window title. Telegram (web and desktop), Discord and X put
/// their count in parentheses ("Telegram (3)", "(3) Home / X") and mark unread without a count with
/// a leading bullet; Slack writes "general - Acme - 3 new items - Slack".
pub fn parse_title(title: &str) -> Unread {
    let count = counted(title).or_else(|| slack_items(title)).unwrap_or(0);
    let marked = title.trim_start().starts_with(['•', '●', '*', '!']);
    Unread {
        count,
        attention: count > 0 || marked,
        more: false,
    }
}

/// The first "(N)" or "(N+)" in the title.
fn counted(title: &str) -> Option<u32> {
    let mut rest = title;
    while let Some(i) = rest.find('(') {
        rest = &rest[i + 1..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            continue;
        }
        let after = &rest[digits.len()..];
        if after.starts_with(')') || after.starts_with("+)") {
            return digits.parse().ok();
        }
    }
    None
}

/// Slack's " - N new items - " / " - 1 new item - ".
fn slack_items(title: &str) -> Option<u32> {
    for (i, _) in title.match_indices(" - ") {
        let rest = &title[i + 3..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            continue;
        }
        let after = &rest[digits.len()..];
        if after.starts_with(" new items - ") || after.starts_with(" new item - ") {
            return digits.parse().ok();
        }
    }
    None
}

/// What a page reported for its app icon badge: a count, "N+", or "flag" for a dot.
pub fn parse_badge(value: &str) -> Option<Unread> {
    let v = value.trim();
    if v == "flag" {
        return Some(Unread {
            count: 0,
            attention: true,
            more: false,
        });
    }
    let (digits, plus) = match v.strip_suffix('+') {
        Some(d) => (d, true),
        None => (v, false),
    };
    if digits.is_empty() || digits.len() > 7 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let count: u32 = digits.parse().ok()?;
    Some(Unread {
        count,
        attention: count > 0,
        more: count > 0 && plus,
    })
}

/// The sidebar badge: nothing (or a dot) without a count, "99+" past 99.
pub fn badge_text(u: &Unread) -> String {
    if !u.attention || u.count == 0 {
        String::new()
    } else if u.count > 99 {
        "99+".into()
    } else if u.more {
        format!("{}+", u.count)
    } else {
        u.count.to_string()
    }
}

/// The host of a URL, lower case, without port or user; "" when it has none.
pub fn host_of(url: &str) -> String {
    let Some((_, rest)) = url.split_once("://") else {
        return String::new();
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    let host = if host.starts_with('[') {
        host
    } else {
        host.split(':').next().unwrap_or("")
    };
    host.to_ascii_lowercase()
}

fn scheme_of(url: &str) -> String {
    url.split_once(':')
        .map(|(s, _)| s.to_ascii_lowercase())
        .unwrap_or_default()
}

pub struct Model {
    ini: Ini,
    services: Vec<Service>,
    current: usize,
    previous: Option<usize>,
    split: Option<(usize, usize)>,
    split_ratio: f64,
    dnd: bool,
    appearance: Choice,
    agents: bool,
    hibernate_after_ms: i64,
    clock: Box<dyn Fn() -> i64>,
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl Model {
    /// Settings from `path` (None: kept in memory only).
    pub fn new(path: Option<&Path>) -> Self {
        Self::with_clock(path, Box::new(now_ms))
    }

    pub fn with_clock(path: Option<&Path>, clock: Box<dyn Fn() -> i64>) -> Self {
        let ini = path.map_or_else(Ini::memory, Ini::open);
        let now = clock();
        let services = catalog()
            .into_iter()
            .map(|spec| {
                let id = spec.id;
                Service {
                    enabled: ini.bool(&format!("{id}/enabled"), true),
                    notifications: ini.bool(&format!("{id}/notifications"), true),
                    inbox: ini.bool(&format!("{id}/inbox"), true),
                    sound: ini.bool(&format!("{id}/sound"), true),
                    hibernate: ini.bool(&format!("{id}/hibernate"), false),
                    zoom: ini.f64(&format!("{id}/zoom"), 1.0).clamp(0.5, 3.0),
                    sleeping: false,
                    unread: Unread::default(),
                    from_title: Unread::default(),
                    from_badge: None,
                    last_seen_ms: now,
                    spec,
                }
            })
            .collect();
        let mut m = Model {
            services,
            current: 0,
            previous: None,
            split: None,
            split_ratio: 0.5,
            dnd: ini.bool("doNotDisturb", false),
            // Before the choice of three there was only `lightMode`: on it was a choice, off was
            // the default, which now follows the desktop.
            appearance: ini.get("appearance").and_then(Choice::parse).unwrap_or(
                if ini.bool("lightMode", false) {
                    Choice::Light
                } else {
                    Choice::System
                },
            ),
            agents: ini.bool("agentAccess", false),
            hibernate_after_ms: 15 * 60 * 1000,
            clock,
            ini,
        };
        m.current = m
            .ini
            .get("current")
            .and_then(|id| m.index_of(id))
            .unwrap_or(0);
        m.ensure_current_enabled();
        m.split_ratio = m.ini.f64("splitRatio", 0.5).clamp(0.2, 0.8);
        let left = m.ini.get("splitLeft").and_then(|id| m.index_of(id));
        let right = m.ini.get("splitRight").and_then(|id| m.index_of(id));
        if let (Some(l), Some(r)) = (left, right) {
            if l != r
                && m.services[l].enabled
                && m.services[r].enabled
                && (m.current == l || m.current == r)
            {
                m.split = Some((l, r));
            }
        }
        m
    }

    pub fn services(&self) -> &[Service] {
        &self.services
    }
    pub fn service(&self, row: usize) -> &Service {
        &self.services[row]
    }
    pub fn len(&self) -> usize {
        self.services.len()
    }
    pub fn current(&self) -> usize {
        self.current
    }
    pub fn split(&self) -> Option<(usize, usize)> {
        self.split
    }
    pub fn split_ratio(&self) -> f64 {
        self.split_ratio
    }
    pub fn do_not_disturb(&self) -> bool {
        self.dnd
    }
    pub fn appearance(&self) -> Choice {
        self.appearance
    }
    /// AI agents may use the web services (Settings → AI agents). Off unless turned on.
    pub fn agent_access(&self) -> bool {
        self.agents
    }
    pub fn hibernate_minutes(&self) -> i64 {
        self.hibernate_after_ms / 60_000
    }
    pub fn set_hibernate_after_ms(&mut self, ms: i64) {
        self.hibernate_after_ms = ms;
    }

    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.services.iter().position(|s| s.spec.id == id)
    }

    /// The desktop app a launcher badge is for, by its desktop id
    /// ("application://zalo-linux.desktop" is Zalo's, "org.telegram.desktop" Telegram's).
    pub fn native_of_launcher(&self, app_uri: &str) -> Option<usize> {
        let id = app_uri.strip_prefix("application://").unwrap_or(app_uri);
        let id = id
            .strip_suffix(".desktop")
            .unwrap_or(id)
            .to_ascii_lowercase();
        self.services
            .iter()
            .position(|s| s.spec.native && !id.is_empty() && id.contains(s.spec.id))
    }

    fn save(&mut self, row: usize, key: &str, value: impl ToString) {
        let id = self.services[row].spec.id;
        self.ini.set(&format!("{id}/{key}"), value);
    }

    pub fn set_current(&mut self, row: usize) {
        if row >= self.services.len() || !self.services[row].enabled {
            return;
        }
        let now = (self.clock)();
        let cur = self.current;
        self.services[cur].last_seen_ms = now;
        let s = &mut self.services[row];
        s.last_seen_ms = now;
        s.sleeping = false;
        if row == self.current {
            return;
        }
        // In a split, a service not on screen takes the place of the current one.
        if let Some((l, r)) = self.split {
            if !self.is_shown(row) {
                if l == self.current {
                    self.set_split(Some((row, r)));
                } else {
                    self.set_split(Some((l, row)));
                }
            }
        }
        self.previous = Some(self.current);
        self.current = row;
        let id = self.services[row].spec.id;
        self.ini.set("current", id);
    }

    pub fn total_unread(&self) -> u32 {
        self.services
            .iter()
            .filter(|s| s.enabled)
            .map(|s| s.unread.count)
            .sum()
    }

    pub fn set_do_not_disturb(&mut self, on: bool) {
        self.dnd = on;
        self.ini.set("doNotDisturb", on);
    }

    pub fn set_appearance(&mut self, c: Choice) {
        self.appearance = c;
        self.ini.set("appearance", c.key());
    }

    pub fn set_agent_access(&mut self, on: bool) {
        self.agents = on;
        self.ini.set("agentAccess", on);
    }

    pub fn set_enabled(&mut self, row: usize, on: bool) {
        if row >= self.services.len() || self.services[row].enabled == on {
            return;
        }
        // Keep at least one service, or the window has nothing to show.
        if !on && self.enabled_at(1).is_none() {
            return;
        }
        if !on && self.split.is_some() && self.is_shown(row) {
            let (l, r) = self.split.unwrap();
            let other = if row == l { r } else { l };
            self.close_split();
            self.set_current(other);
        }
        let s = &mut self.services[row];
        s.enabled = on;
        s.sleeping = false;
        s.unread = Unread::default();
        s.from_title = Unread::default();
        s.from_badge = None;
        self.save(row, "enabled", on);
        if on {
            self.set_current(row);
        } else {
            self.ensure_current_enabled();
        }
    }

    pub fn set_notifications(&mut self, row: usize, on: bool) {
        self.services[row].notifications = on;
        self.save(row, "notifications", on);
    }

    /// Whether the service's new messages go to the inbox.
    pub fn set_inbox(&mut self, row: usize, on: bool) {
        self.services[row].inbox = on;
        self.save(row, "inbox", on);
    }

    pub fn set_sound(&mut self, row: usize, on: bool) {
        self.services[row].sound = on;
        self.save(row, "sound", on);
    }

    pub fn set_hibernate(&mut self, row: usize, on: bool) {
        let now = (self.clock)();
        let s = &mut self.services[row];
        s.hibernate = on;
        s.last_seen_ms = now;
        self.save(row, "hibernate", on);
    }

    pub fn set_zoom(&mut self, row: usize, zoom: f64) {
        let zoom = (zoom * 100.0).round() / 100.0;
        let zoom = zoom.clamp(0.5, 3.0);
        if (zoom - self.services[row].zoom).abs() < 1e-9 {
            return;
        }
        self.services[row].zoom = zoom;
        self.save(row, "zoom", zoom);
    }

    /// A window title changed. Ignored while asleep: a discarded page's empty title must not
    /// wipe the last known count.
    pub fn report_title(&mut self, row: usize, title: &str) -> bool {
        if row >= self.services.len() || self.services[row].sleeping {
            return false;
        }
        self.services[row].from_title = parse_title(title);
        self.update_unread(row)
    }

    /// The count the page gives its app icon. Once a service reports one, it wins over the
    /// title, which is only a guess.
    pub fn report_badge(&mut self, row: usize, value: &str) -> bool {
        if row >= self.services.len() || self.services[row].sleeping {
            return false;
        }
        let Some(state) = parse_badge(value) else {
            return false;
        };
        self.services[row].from_badge = Some(state);
        self.update_unread(row)
    }

    /// A desktop app's launcher badge (launcher::Badge): the count it gives its dock icon,
    /// which wins over the title as a page's badge does. A hidden count is none.
    pub fn report_launcher(
        &mut self,
        row: usize,
        count: Option<i64>,
        visible: Option<bool>,
    ) -> bool {
        let value = match (count, visible) {
            (_, Some(false)) => "0".to_string(),
            (Some(n), _) => n.clamp(0, 9_999_999).to_string(),
            (None, _) => return false,
        };
        self.report_badge(row, &value)
    }

    fn update_unread(&mut self, row: usize) -> bool {
        let s = &mut self.services[row];
        let state = s.from_badge.unwrap_or(s.from_title);
        let changed = state != s.unread;
        s.unread = state;
        changed
    }

    pub fn sleep(&mut self, row: usize) {
        if row >= self.services.len() || self.is_shown(row) || !self.services[row].enabled {
            return;
        }
        self.services[row].sleeping = true;
    }

    /// Wakes a sleeping service without showing it (it counts as just seen).
    pub fn wake(&mut self, row: usize) {
        let now = (self.clock)();
        let s = &mut self.services[row];
        s.sleeping = false;
        s.last_seen_ms = now;
    }

    pub fn step(&mut self, delta: i32) {
        let n = self.services.len() as i32;
        for i in 1..=n {
            let row = (((self.current as i32 + delta * i) % n + n) % n) as usize;
            // In a split, stepping changes the current pane and skips the other.
            if self.services[row].enabled && (row == self.current || !self.is_shown(row)) {
                self.set_current(row);
                return;
            }
        }
    }

    pub fn keeps_inside(&self, row: usize, url: &str) -> bool {
        if row >= self.services.len() {
            return false;
        }
        if matches!(scheme_of(url).as_str(), "about" | "blob" | "data") {
            return true;
        }
        let host = host_of(url);
        if host.is_empty() || !matches!(scheme_of(url).as_str(), "https" | "http") {
            return false;
        }
        self.services[row]
            .spec
            .hosts
            .iter()
            .chain(AUTH_HOSTS.iter())
            .any(|h| host == *h || host.ends_with(&format!(".{h}")))
    }

    /// The nth service shown in the sidebar (skipping disabled ones), for Ctrl+1..9.
    pub fn enabled_at(&self, position: usize) -> Option<usize> {
        self.services
            .iter()
            .enumerate()
            .filter(|(_, s)| s.enabled)
            .nth(position)
            .map(|(i, _)| i)
    }

    /// On screen: the current service, or the other pane of a split.
    pub fn is_shown(&self, row: usize) -> bool {
        row == self.current || self.split.is_some_and(|(l, r)| row == l || row == r)
    }

    /// Whether a notification from this service should reach the desktop.
    pub fn should_notify(&self, row: usize, window_active: bool) -> bool {
        if row >= self.services.len() || self.dnd {
            return false;
        }
        let s = &self.services[row];
        if !s.enabled || !s.notifications {
            return false;
        }
        // The message is already on screen.
        !(window_active && self.is_shown(row))
    }

    /// Puts services to sleep that allow it and have been out of sight longer than the
    /// hibernate delay. Returns the rows that fell asleep.
    pub fn check_hibernation(&mut self, now_ms: i64) -> Vec<usize> {
        let mut slept = Vec::new();
        for row in 0..self.services.len() {
            let s = &self.services[row];
            if s.enabled
                && s.hibernate
                && !s.sleeping
                && !self.is_shown(row)
                && now_ms - s.last_seen_ms >= self.hibernate_after_ms
            {
                self.sleep(row);
                slept.push(row);
            }
        }
        slept
    }

    fn ensure_current_enabled(&mut self) {
        if self.services[self.current].enabled {
            return;
        }
        if let Some(first) = self.enabled_at(0) {
            self.set_current(first);
        }
    }

    fn set_split(&mut self, split: Option<(usize, usize)>) {
        if split == self.split {
            return;
        }
        self.split = split;
        let id = |row: Option<usize>| row.map(|r| self.services[r].spec.id).unwrap_or("");
        let (l, r) = (id(split.map(|s| s.0)), id(split.map(|s| s.1)));
        self.ini.set("splitLeft", l);
        self.ini.set("splitRight", r);
    }

    /// Shows the service beside the current one; it becomes current.
    pub fn open_split(&mut self, row: usize) {
        if row >= self.services.len() || !self.services[row].enabled || row == self.current {
            return;
        }
        match self.split {
            None => self.set_split(Some((self.current, row))),
            Some((l, _)) if !self.is_shown(row) => {
                // Replace the pane that isn't current, keeping the current one.
                let cur = self.current;
                self.set_split(Some(if l == cur { (cur, row) } else { (row, cur) }));
            }
            _ => {}
        }
        self.set_current(row);
    }

    pub fn close_split(&mut self) {
        self.set_split(None);
    }

    /// Splits with the service used before the current one, or closes the split.
    pub fn toggle_split(&mut self) {
        if self.split.is_some() {
            self.close_split();
            return;
        }
        if let Some(p) = self
            .previous
            .filter(|&p| p != self.current && self.services[p].enabled)
        {
            self.open_split(p);
            return;
        }
        let n = self.services.len();
        for i in 1..n {
            let row = (self.current + i) % n;
            if self.services[row].enabled {
                self.open_split(row);
                return;
            }
        }
    }

    /// Moves the divider; `save` writes it to the settings (at the end of a drag, not on every
    /// pointer move).
    pub fn set_split_ratio(&mut self, ratio: f64, save: bool) {
        self.split_ratio = ratio.clamp(0.2, 0.8);
        if save {
            self.ini
                .set("splitRatio", (self.split_ratio * 1000.0).round() / 1000.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    fn temp() -> std::path::PathBuf {
        crate::testutil::tempdir("model").join("settings.ini")
    }

    #[test]
    fn reads_unread_from_titles() {
        let rows: [(&str, u32, bool); 10] = [
            ("(3) WhatsApp", 3, true),
            ("(20+) Messenger", 20, true),
            ("(2) Discord | #general", 2, true),
            ("(4) Home / X", 4, true),
            ("Telegram (12)", 12, true),
            ("• Discord | Friends", 0, true),
            ("* general - Acme - Slack", 0, true),
            ("! general - Acme - Slack", 0, true),
            ("Telegram", 0, false),
            ("", 0, false),
        ];
        for (title, count, attention) in rows {
            let u = parse_title(title);
            assert_eq!((u.count, u.attention), (count, attention), "{title:?}");
        }
    }

    #[test]
    fn reads_slack_titles() {
        let u = parse_title("general (Channel) - Acme - 3 new items - Slack");
        assert_eq!(u.count, 3);
        assert!(u.attention);
        assert_eq!(
            parse_title("general (Channel) - Acme - 1 new item - Slack").count,
            1
        );
        assert!(!parse_title("Q3 - 2024 plans - Slack").attention);
    }

    #[test]
    fn reads_app_badges() {
        let rows: [(&str, bool, u32, bool, &str); 6] = [
            ("7", true, 7, true, "7"),
            ("0", true, 0, false, ""),
            ("flag", true, 0, true, ""),
            ("5+", true, 5, true, "5+"),
            ("445", true, 445, true, "99+"),
            ("abc", false, 0, false, ""),
        ];
        for (value, valid, count, attention, text) in rows {
            let u = parse_badge(value);
            assert_eq!(u.is_some(), valid, "{value}");
            let Some(u) = u else { continue };
            assert_eq!((u.count, u.attention), (count, attention), "{value}");
            assert_eq!(badge_text(&u), text, "{value}");
        }
    }

    #[test]
    fn prefers_the_app_badge_over_the_title() {
        let mut m = Model::new(Some(&temp()));
        let messenger = m.index_of("messenger").unwrap();
        let unread = |m: &Model| m.service(messenger).unread.count;
        m.report_title(messenger, "(2) Messenger");
        assert_eq!(unread(&m), 2);
        m.report_badge(messenger, "5");
        assert_eq!(unread(&m), 5);
        // A later title no longer counts once the page reports a badge.
        m.report_title(messenger, "Messenger");
        assert_eq!(unread(&m), 5);
        m.report_badge(messenger, "0");
        assert_eq!(unread(&m), 0);
        assert_eq!(m.total_unread(), 0);
    }

    #[test]
    fn counts_a_desktop_apps_launcher_badge() {
        let mut m = Model::new(Some(&temp()));
        let zalo = m.index_of("zalo").unwrap();
        let of = |uri| m.native_of_launcher(uri);
        assert_eq!(of("application://zalo-linux.desktop"), Some(zalo));
        assert_eq!(
            of("application://org.telegram.desktop.desktop"),
            m.index_of("telegram")
        );
        assert_eq!(of("application://Slack.desktop"), m.index_of("slack"));
        // Web services have no desktop app; unknown apps are no one's.
        assert_eq!(of("application://whatsapp.desktop"), None);
        assert_eq!(of("application://firefox.desktop"), None);
        assert_eq!(of(""), None);

        let unread = |m: &Model| m.service(zalo).badge_text();
        // Zalo's window title never holds a count: the badge is the only one.
        m.report_title(zalo, "Zalo");
        assert!(m.report_launcher(zalo, Some(23), Some(true)));
        assert_eq!(unread(&m), "23");
        m.report_title(zalo, " Zalo - bạn có tin nhắn mới ");
        assert_eq!(unread(&m), "23");
        assert!(m.report_launcher(zalo, Some(140), None));
        assert_eq!(unread(&m), "99+");
        // Only the visibility, or nothing: hidden is none, nothing changes nothing.
        assert!(!m.report_launcher(zalo, None, None));
        assert!(m.report_launcher(zalo, None, Some(false)));
        assert_eq!(unread(&m), "");
        assert!(!m.report_launcher(zalo, Some(-4), Some(true)));
        assert_eq!(unread(&m), "");
        assert_eq!(m.total_unread(), 0);
    }

    #[test]
    fn splits_the_window_between_two_services() {
        let path = temp();
        let (zalo, slack, telegram, messenger) = (0, 1, 2, 3);
        {
            let mut m = Model::new(Some(&path));
            m.set_current(zalo);
            m.open_split(slack);
            assert_eq!(m.split(), Some((zalo, slack)));
            assert_eq!(m.current(), slack);
            assert!(m.is_shown(zalo) && m.is_shown(slack) && !m.is_shown(messenger));

            // Picking a service not on screen replaces the current pane.
            m.set_current(telegram);
            assert_eq!(m.split(), Some((zalo, telegram)));
            // Picking the other pane only moves the focus.
            m.set_current(zalo);
            assert_eq!(m.split(), Some((zalo, telegram)));
            assert_eq!(m.current(), zalo);

            // Neither pane notifies while the window is in front, nor sleeps.
            assert!(!m.should_notify(telegram, true));
            assert!(m.should_notify(messenger, true));
            m.sleep(telegram);
            assert!(!m.service(telegram).sleeping);

            // Stepping moves the current pane and skips the other one.
            m.step(1);
            assert_eq!(m.current(), slack);
            assert_eq!(m.split(), Some((slack, telegram)));

            // Moves during a drag are not saved; the end of the drag is.
            m.set_split_ratio(0.3, false);
            assert_eq!(m.split_ratio(), 0.3);
            assert!(
                !std::fs::read_to_string(&path)
                    .unwrap()
                    .contains("splitRatio=0.3")
            );
            m.set_split_ratio(0.95, true);
            assert_eq!(m.split_ratio(), 0.8);
        }
        // The split and its ratio come back on the next start.
        let mut m = Model::new(Some(&path));
        assert_eq!(m.split(), Some((slack, telegram)));
        assert_eq!(m.split_ratio(), 0.8);

        // Turning off a service on screen closes the split.
        m.set_enabled(telegram, false);
        assert_eq!(m.split(), None);
        assert_eq!(m.current(), slack);

        // Toggling splits with the service used before.
        m.set_current(messenger);
        m.toggle_split();
        assert_eq!(m.split(), Some((messenger, slack)));
        m.toggle_split();
        assert_eq!(m.split(), None);
    }

    #[test]
    fn saves_settings_per_service() {
        let path = temp();
        {
            let mut m = Model::new(Some(&path));
            let slack = m.index_of("slack").unwrap();
            m.set_notifications(slack, false);
            m.set_sound(slack, false);
            m.set_hibernate(m.index_of("whatsapp").unwrap(), true);
            m.set_zoom(slack, 1.2);
            m.set_current(m.index_of("telegram").unwrap());
            assert_eq!(m.appearance(), Choice::System);
            m.set_appearance(Choice::Dark);
            assert!(!m.agent_access(), "agents stay out unless let in");
            m.set_agent_access(true);
        }
        let m = Model::new(Some(&path));
        assert!(m.agent_access());
        let at = |id: &str| m.service(m.index_of(id).unwrap());
        assert!(!at("slack").notifications);
        assert!(!at("slack").sound);
        assert!(at("zalo").notifications);
        assert!(at("whatsapp").hibernate);
        assert_eq!(at("slack").zoom, 1.2);
        assert_eq!(m.current(), m.index_of("telegram").unwrap());
        assert_eq!(m.appearance(), Choice::Dark);
    }

    #[test]
    fn reads_the_old_light_mode_switch() {
        let path = temp();
        std::fs::write(&path, "lightMode=true\n").unwrap();
        assert_eq!(Model::new(Some(&path)).appearance(), Choice::Light);
        std::fs::write(&path, "lightMode=false\n").unwrap();
        assert_eq!(Model::new(Some(&path)).appearance(), Choice::System);
        // The new key wins once it is there.
        std::fs::write(&path, "lightMode=true\nappearance=dark\n").unwrap();
        assert_eq!(Model::new(Some(&path)).appearance(), Choice::Dark);
    }

    #[test]
    fn decides_which_notifications_reach_the_desktop() {
        let mut m = Model::new(None);
        let (zalo, slack) = (m.index_of("zalo").unwrap(), m.index_of("slack").unwrap());
        m.set_current(zalo);
        assert!(m.should_notify(slack, true));
        assert!(m.should_notify(zalo, false));
        assert!(!m.should_notify(zalo, true)); // Already on screen.
        m.set_notifications(slack, false);
        assert!(!m.should_notify(slack, true));
        m.set_do_not_disturb(true);
        assert!(!m.should_notify(zalo, false));
    }

    #[test]
    fn disabling_moves_away_and_keeps_one() {
        let mut m = Model::new(None);
        m.set_current(0);
        m.set_enabled(0, false);
        assert_eq!(m.current(), 1);
        for row in 1..m.len() {
            m.set_enabled(row, false);
        }
        assert!(m.service(m.len() - 1).enabled);
        assert_eq!(m.enabled_at(0), Some(m.len() - 1));
        assert_eq!(m.enabled_at(1), None);
    }

    #[test]
    fn steps_over_disabled_services() {
        let mut m = Model::new(None);
        m.set_current(0);
        m.set_enabled(1, false);
        m.step(1);
        assert_eq!(m.current(), 2);
        m.step(-1);
        assert_eq!(m.current(), 0);
        m.step(-1);
        assert_eq!(m.current(), m.len() - 1);
    }

    #[test]
    fn totals_unread_of_enabled_services() {
        let mut m = Model::new(None);
        assert!(m.report_title(0, "(2) Zalo"));
        assert!(m.report_title(2, "(5) Messenger"));
        assert!(!m.report_title(2, "(5) Messenger")); // No change, nothing to redraw.
        assert_eq!(m.total_unread(), 7);
        m.set_enabled(2, false);
        assert_eq!(m.total_unread(), 2);
    }

    #[test]
    fn sleeps_only_what_allows_it() {
        let now = Rc::new(Cell::new(1_000_000i64));
        let clock = now.clone();
        let mut m = Model::with_clock(None, Box::new(move || clock.get()));
        m.set_hibernate_after_ms(60_000);
        m.set_current(0);
        m.set_hibernate(1, true);
        m.set_hibernate(0, true);

        now.set(now.get() + 30_000);
        assert!(m.check_hibernation(now.get()).is_empty());
        assert!(!m.service(1).sleeping);

        now.set(now.get() + 31_000);
        assert_eq!(m.check_hibernation(now.get()), vec![1]);
        assert!(m.service(1).sleeping);
        assert!(!m.service(0).sleeping); // On screen.
        assert!(!m.service(2).sleeping); // Not allowed.

        // Titles of a discarded page don't wipe the last known unread count.
        assert!(!m.report_title(1, ""));
        m.set_current(1);
        assert!(!m.service(1).sleeping);
    }

    #[test]
    fn keeps_service_links_inside() {
        let m = Model::new(None);
        let id = |s: &str| m.index_of(s).unwrap();
        let (whatsapp, messenger, x) = (id("whatsapp"), id("messenger"), id("x"));
        assert!(m.keeps_inside(whatsapp, "https://web.whatsapp.com/"));
        assert!(m.keeps_inside(whatsapp, "https://accounts.google.com/o/oauth2"));
        assert!(!m.keeps_inside(whatsapp, "https://github.com/acme"));
        assert!(!m.keeps_inside(whatsapp, "https://notwhatsapp.com/"));
        // The desktop apps open their links themselves.
        assert!(!m.keeps_inside(id("slack"), "https://acme.slack.com/"));
        assert!(m.keeps_inside(messenger, "https://www.messenger.com/t/1"));
        // A post or reel shared in a chat opens in the browser.
        assert!(!m.keeps_inside(messenger, "https://www.facebook.com/share/v/1abc/"));
        assert!(m.keeps_inside(messenger, "about:blank"));
        // X's shortened links lead elsewhere, so they open in the browser.
        assert!(m.keeps_inside(x, "https://x.com/i/chat"));
        assert!(m.keeps_inside(x, "https://twitter.com/home"));
        assert!(!m.keeps_inside(x, "https://t.co/abc"));
        // Case, ports and look-alikes.
        assert!(m.keeps_inside(x, "https://X.COM:443/home"));
        assert!(!m.keeps_inside(x, "https://x.com.evil.example/"));
        assert!(!m.keeps_inside(x, "javascript:alert(1)"));
    }

    #[test]
    fn falls_back_on_bad_settings() {
        let path = temp();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "[General]\ncurrent=nope\nsplitRatio=abc\nsplitLeft=slack\nsplitRight=slack\n[x]\nzoom=9\n")
            .unwrap();
        let m = Model::new(Some(&path));
        assert_eq!(m.current(), 0);
        assert_eq!(m.split_ratio(), 0.5);
        assert_eq!(m.split(), None);
        assert_eq!(m.service(m.index_of("x").unwrap()).zoom, 3.0);
    }

    #[test]
    fn finds_hosts() {
        assert_eq!(
            host_of("https://user@Web.WhatsApp.com:8443/x?y#z"),
            "web.whatsapp.com"
        );
        assert_eq!(host_of("about:blank"), "");
        assert_eq!(host_of("file:///tmp/a.html"), "");
    }
}
