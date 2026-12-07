//! `desktop-notify`: the desktop notifications Telegram, Slack and Zalo send. The apps reach the
//! session bus through Chathub's proxy (busproxy.rs), which sees each `Notify` call on its way to
//! the desktop; the desktop still shows it as before. So it needs no account, token or API of any
//! app. What it gets is what the notification shows: a title (the chat or the person), a preview,
//! no chat id, and nothing while the app does not notify (its window has focus, the chat is
//! muted).
//!
//! Only the apps on the proxy are heard, and those all run inside this Chathub: a Slack or a
//! Telegram open outside it never shows up. A snap app keeps the desktop's bus and is not heard.

use std::sync::Arc;

use super::{Adapter, Caps, Chat, Event, Message, Open, Sink, plain};
use crate::busproxy::{Notification, Proxy};

pub struct DesktopNotify {
    bus: Option<Arc<Proxy>>,
}

impl DesktopNotify {
    pub fn new(bus: Option<Arc<Proxy>>) -> Self {
        DesktopNotify { bus }
    }
}

impl Adapter for DesktopNotify {
    fn name(&self) -> &'static str {
        "desktop-notify"
    }
    fn covers(&self) -> &'static [&'static str] {
        &["telegram", "slack", "zalo"]
    }
    fn priority(&self) -> u8 {
        10
    }
    fn caps(&self) -> Caps {
        Caps::default()
    }
    fn start(&mut self, sink: Sink) {
        let Some(bus) = &self.bus else {
            sink(Event::Health {
                adapter: self.name(),
                up: false,
                detail: "no session bus for the apps".into(),
            });
            return;
        };
        let heard = sink.clone();
        let debug = std::env::var_os("CHATHUB_DEBUG").is_some();
        bus.on_notify(Some(Arc::new(move |n: Notification| {
            let exe = n.pid.map(exe_of).unwrap_or_default();
            if debug {
                eprintln!("[inbox] notify from {:?} pid {:?} {exe}", n.app, n.pid);
            }
            if let Some(m) = message(&n, &exe, crate::model::now_ms()) {
                heard(Event::Message(m));
            }
        })));
        sink(Event::Health {
            adapter: self.name(),
            up: true,
            detail: String::new(),
        });
    }
    fn stop(&mut self) {
        if let Some(bus) = &self.bus {
            bus.on_notify(None);
        }
    }
}

fn exe_of(pid: u32) -> String {
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The inbox message for a notification from a chat app; `exe` is its process's executable.
pub fn message(n: &Notification, exe: &str, at_ms: i64) -> Option<Message> {
    // Chathub's own notifications (the web services') reach the inbox from the pages.
    if n.app == "Chathub" {
        return None;
    }
    let service = service_of(&n.app, exe)?;
    let summary = plain(&n.summary);
    let body = plain(&n.body);
    if summary.trim().is_empty() && body.trim().is_empty() {
        return None;
    }
    let pid = n.pid.unwrap_or(0);
    let key = if n.replaces == 0 {
        format!("{pid}/{}/{at_ms}", n.serial)
    } else {
        // An update of a notification already shown: the same words again are not a new
        // message, other words are.
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (&summary, &body).hash(&mut h);
        format!("{pid}/r{}/{:x}", n.replaces, h.finish())
    };
    Some(Message {
        service: service.to_string(),
        adapter: "desktop-notify",
        key,
        at_ms,
        chat: Chat {
            id: None,
            name: summary,
        },
        sender: None,
        text: body,
        outgoing: false,
        open: Open::Service,
    })
}

/// Which app sent it, by its name on D-Bus ("Telegram Desktop", "Slack", "Zalo") or its
/// executable.
pub fn service_of(app: &str, exe: &str) -> Option<&'static str> {
    let both = format!("{app} {exe}").to_lowercase();
    ["telegram", "slack", "zalo"]
        .into_iter()
        .find(|s| both.contains(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(app: &str, summary: &str, body: &str) -> Notification {
        Notification {
            pid: Some(4040),
            serial: 7,
            replaces: 0,
            app: app.into(),
            summary: summary.into(),
            body: body.into(),
        }
    }

    #[test]
    fn keeps_only_the_chat_apps() {
        let slack = n("Slack", "#dev", "<b>Bình</b>: deploy xong &amp; chạy rồi");
        let m = message(&slack, "/usr/lib/slack/slack", 5).unwrap();
        assert_eq!(
            (m.service.as_str(), m.chat.name.as_str(), m.text.as_str()),
            ("slack", "#dev", "Bình: deploy xong & chạy rồi")
        );
        assert_eq!((m.key.as_str(), m.at_ms), ("4040/7/5", 5));
        // Zalo's Electron may name itself "electron": its path tells.
        let zalo = "/home/u/.local/share/zalo-linux/versions/1/electron/electron";
        let m = message(&n("electron", "Hà", "alo"), zalo, 1).unwrap();
        assert_eq!(m.service, "zalo");
        // Chathub's own notices, other apps (Chromium on the same bus), empty ones: not kept.
        assert!(message(&n("Chathub", "a", "b"), "/usr/bin/chathub", 1).is_none());
        assert!(message(&n("Chromium", "a", "b"), "/usr/lib/chromium/chromium", 1).is_none());
        assert!(message(&n("Telegram Desktop", "", " "), "/opt/telegram/Telegram", 1).is_none());
    }

    #[test]
    fn an_update_with_the_same_words_is_the_same_message() {
        let tg = "/opt/telegram/Telegram";
        let update = |body: &str, serial: u32| Notification {
            serial,
            replaces: 12,
            ..n("Telegram Desktop", "Nhóm Dev", body)
        };
        let a = message(&update("2 tin mới", 8), tg, 10).unwrap();
        let b = message(&update("2 tin mới", 9), tg, 20).unwrap();
        let c = message(&update("3 tin mới", 10), tg, 30).unwrap();
        assert_eq!(a.key, b.key);
        assert_ne!(a.key, c.key);
    }
}
