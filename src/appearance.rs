//! Light or dark: what the user picks in Chathub (follow the desktop, light, dark) and what the
//! desktop says, read and watched through xdg-desktop-portal's Settings (the
//! `org.freedesktop.appearance` `color-scheme` that Omarchy sets with its theme).
//!
//! Every app reads that same setting (Telegram, Slack's and Zalo's Electron, Chromium), so the
//! choice reaches them through `busproxy.rs`, and the web pages through CDP (`web.rs`).

use std::io;
use std::time::Duration;

use crate::dbus::{self, Conn, METHOD_RETURN, SIGNAL};

pub const PORTAL: &str = "org.freedesktop.portal.Desktop";
pub const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
pub const SETTINGS: &str = "org.freedesktop.portal.Settings";
pub const NAMESPACE: &str = "org.freedesktop.appearance";
pub const KEY: &str = "color-scheme";
/// GNOME's own key, which the portal also serves ("prefer-dark", "prefer-light", "default").
pub const GNOME_NAMESPACE: &str = "org.gnome.desktop.interface";

/// The portal's values (0 is "no preference").
pub const DARK: u32 = 1;
pub const LIGHT: u32 = 2;

/// Dark unless the scheme says light. "No preference" reads as light, as the spec and Chromium
/// take it.
pub fn is_dark(scheme: u32) -> bool {
    scheme == DARK
}

pub fn gnome_value(scheme: u32) -> &'static str {
    match scheme {
        DARK => "prefer-dark",
        LIGHT => "prefer-light",
        _ => "default",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// What the desktop says.
    System,
    Light,
    Dark,
}

impl Choice {
    pub const ALL: [Choice; 3] = [Choice::System, Choice::Light, Choice::Dark];

    pub fn key(self) -> &'static str {
        match self {
            Choice::System => "system",
            Choice::Light => "light",
            Choice::Dark => "dark",
        }
    }

    pub fn parse(s: &str) -> Option<Choice> {
        Choice::ALL.into_iter().find(|c| c.key() == s)
    }

    /// The scheme the apps get instead of the desktop's; None to leave them the desktop's.
    pub fn forced(self) -> Option<u32> {
        match self {
            Choice::System => None,
            Choice::Light => Some(LIGHT),
            Choice::Dark => Some(DARK),
        }
    }

    pub fn scheme(self, desktop: u32) -> u32 {
        self.forced().unwrap_or(desktop)
    }
}

/// The scheme in a reply to Settings.ReadOne (`v` holding `u`) or the older Read (`v` holding
/// `v` holding `u`).
fn scheme_in(m: &dbus::Message) -> Option<u32> {
    let mut r = m.body();
    let mut sig = r.signature().ok()?;
    if sig == "v" {
        sig = r.signature().ok()?;
    }
    (sig == "u").then(|| r.u32().ok()).flatten()
}

/// A connection to the session bus that knows the desktop's color scheme and hears when it
/// changes.
pub struct Desktop {
    conn: Conn,
    /// The desktop's scheme; dark until the portal says otherwise (Chathub's look before).
    pub scheme: u32,
    /// The portal's unique name: its signals come from it.
    pub portal: Option<String>,
    asking: Option<(u32, &'static str)>,
}

impl Desktop {
    /// Connects and asks the portal, waiting at most `wait` for its answer (a portal that is
    /// still starting answers later, in `watch`).
    pub fn open(address: &str, wait: Duration) -> io::Result<Desktop> {
        let mut conn = Conn::open(address, wait)?;
        // From the portal's owner only (the bus resolves the name): another process of the user's
        // cannot pose as the desktop.
        conn.add_match(&format!(
            "type='signal',sender='{PORTAL}',interface='{SETTINGS}',member='SettingChanged',path='{PORTAL_PATH}',arg0='{NAMESPACE}'"
        ))?;
        conn.add_match(&format!(
            "type='signal',sender='{}',member='NameOwnerChanged',arg0='{PORTAL}'",
            dbus::BUS
        ))?;
        let mut d = Desktop {
            conn,
            scheme: DARK,
            portal: None,
            asking: None,
        };
        d.ask("ReadOne")?;
        let (serial, _) = d.asking.expect("just asked");
        match d.conn.reply_to(serial, wait) {
            Ok(m) => {
                d.answer(&m)?;
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {}
            Err(e) => return Err(e),
        }
        Ok(d)
    }

    fn ask(&mut self, method: &'static str) -> io::Result<()> {
        let serial = self.conn.call_async(
            PORTAL,
            PORTAL_PATH,
            SETTINGS,
            method,
            "ss",
            &dbus::strings(&[NAMESPACE, KEY]),
            0,
        )?;
        self.asking = Some((serial, method));
        Ok(())
    }

    /// The reply to our question. A portal older than ReadOne gets asked with Read. Returns
    /// whether the scheme or the portal's name changed.
    fn answer(&mut self, m: &dbus::Message) -> io::Result<bool> {
        let method = self.asking.take().map_or("", |(_, m)| m);
        if m.header.kind != METHOD_RETURN {
            if method == "ReadOne" {
                self.ask("Read")?;
            }
            return Ok(false);
        }
        let before = (self.scheme, self.portal.clone());
        if let Some(s) = scheme_in(m) {
            self.scheme = s;
        }
        if m.header.sender.is_some() {
            self.portal = m.header.sender.clone();
        }
        Ok(before != (self.scheme, self.portal.clone()))
    }

    /// Runs until the bus goes away, calling `changed` with the scheme and the portal's name each
    /// time either changes.
    pub fn watch(mut self, changed: impl Fn(u32, Option<String>)) {
        loop {
            let m = match self.conn.next() {
                Ok(Some(m)) => m,
                Ok(None) => return eprintln!("[appearance] the session bus has gone"),
                Err(e) => return eprintln!("[appearance] session bus: {e}"),
            };
            let h = &m.header;
            let news = if self
                .asking
                .is_some_and(|(serial, _)| h.reply_serial == Some(serial))
            {
                self.answer(&m).unwrap_or(false)
            } else if h.kind == SIGNAL && h.is(SETTINGS, "SettingChanged") {
                let mut r = m.body();
                let named = r.string().ok() == Some(NAMESPACE) && r.string().ok() == Some(KEY);
                let value = named
                    .then(|| r.signature().ok().filter(|s| *s == "u").and(r.u32().ok()))
                    .flatten();
                match value {
                    Some(v) => {
                        let before = (self.scheme, self.portal.clone());
                        self.scheme = v;
                        self.portal = h.sender.clone().or(self.portal.take());
                        before != (self.scheme, self.portal.clone())
                    }
                    None => false,
                }
            } else if h.kind == SIGNAL && h.is(dbus::BUS, "NameOwnerChanged") {
                // The portal restarted (or started): a new name, which the proxy's announcements
                // must carry, and maybe a new answer.
                let owner = m.strings(3).and_then(|v| v.into_iter().nth(2));
                if owner.as_deref().is_some_and(|o| !o.is_empty()) && owner != self.portal {
                    self.portal = owner;
                    let _ = self.ask("ReadOne");
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if news {
                changed(self.scheme, self.portal.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_forces_a_scheme_or_follows_the_desktop() {
        assert_eq!(Choice::System.scheme(LIGHT), LIGHT);
        assert_eq!(Choice::System.scheme(DARK), DARK);
        assert_eq!(Choice::Light.scheme(DARK), LIGHT);
        assert_eq!(Choice::Dark.scheme(LIGHT), DARK);
        assert_eq!(Choice::System.forced(), None);
        for c in Choice::ALL {
            assert_eq!(Choice::parse(c.key()), Some(c));
        }
        assert_eq!(Choice::parse("blue"), None);
        assert!(is_dark(DARK));
        assert!(!is_dark(LIGHT));
        assert!(!is_dark(0));
        assert_eq!(gnome_value(DARK), "prefer-dark");
    }
}
