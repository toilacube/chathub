//! The inbox: new messages from every service in one feed, whichever way each service can be
//! watched. A service is watched by **adapters** (`Adapter`): each one says which services it
//! covers, how well (`priority`) and what it can do (`Caps`), and sends `Event`s to a `Sink`.
//! For each service the inbox keeps the messages of one adapter only, the healthy one with the
//! highest priority, so the same message never shows twice and a better adapter that stops (Zalo
//! closed) hands its service back to the fallback (desktop notifications) on its own.
//!
//! Adapters today:
//!
//! | adapter | services | priority | how |
//! | --- | --- | --- | --- |
//! | `web-notify` | messenger, whatsapp, x | 10 | the page's notifications, from `inject/notify-shim.js` (`Hub::on_web`) |
//! | `desktop-notify` | telegram, slack, zalo | 10 | the apps' desktop notifications, heard by Chathub's bus proxy (`dbus.rs`) |
//! | `zalo-cli` | zalo | 50 | `zalo-cli watch --json` (`zalo.rs`) |
//!
//! A port of a service to a real API (Telegram over TDLib, Slack's Web API) is one more adapter
//! with a higher priority: nothing else changes.
//!
//! The feed is a JSON Lines file next to the control socket (`feed_path`), private to the user
//! and gone at logout ($XDG_RUNTIME_DIR), with the adapters' state beside it (`status_path`).
//! `chathub --inbox` reads both (`cli.rs`).

pub mod cli;
pub mod dbus;
pub mod zalo;

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

/// The messages kept in memory and, after trimming, in the feed file.
const KEEP: usize = 500;

/// A conversation: its id when the adapter knows one (enough to reply or open it), and the name
/// people see.
#[derive(Clone, Debug, PartialEq)]
pub struct Chat {
    pub id: Option<String>,
    pub name: String,
}

/// How to get to a message from the inbox.
#[derive(Clone, Debug, PartialEq)]
pub enum Open {
    /// Show the service.
    Service,
    /// Show the service and click the page's notification (the page opens its chat): the
    /// `index`th of the page's load `page` (notify-shim.js), in the CDP `session`.
    WebNotification {
        session: String,
        page: String,
        index: u64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    /// The service id from `model::catalog`.
    pub service: String,
    pub adapter: &'static str,
    /// Unique per adapter: a message seen twice is kept once.
    pub key: String,
    pub at_ms: i64,
    pub chat: Chat,
    /// Who wrote it, when the adapter can tell (a notification often cannot).
    pub sender: Option<String>,
    pub text: String,
    /// Sent by the user (from another device, or another app).
    pub outgoing: bool,
    pub open: Open,
}

/// What an adapter can do. Only `watch` is used today; the others say what a later step may
/// build on (reply from the inbox, read back history, open the exact chat).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Caps {
    /// Messages carry a chat id, not only a name.
    pub chat_ids: bool,
    /// The whole message, not a notification's preview.
    pub full_text: bool,
    /// Sees messages while the app would not notify (window focused, chat muted, own messages).
    pub every_message: bool,
    pub history: bool,
    pub reply: bool,
    pub open_chat: bool,
}

#[derive(Clone, Debug)]
pub enum Event {
    Message(Message),
    /// The adapter started watching (`up`) or stopped, with why.
    Health {
        adapter: &'static str,
        up: bool,
        detail: String,
    },
}

pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

/// One way of watching services. `start` begins sending events to the sink (from its own
/// threads); `stop` ends it, leaving no process behind.
pub trait Adapter: Send {
    fn name(&self) -> &'static str;
    fn covers(&self) -> &'static [&'static str];
    /// For each service, the healthy adapter with the highest priority is the one kept.
    fn priority(&self) -> u8;
    fn caps(&self) -> Caps;
    fn start(&mut self, sink: Sink);
    fn stop(&mut self) {}
}

/// The page notifications Chathub already gets from every web service. Chathub itself feeds it
/// (`Hub::on_web` builds the messages with `web_message`), so it has no thread of its own.
pub struct WebNotify;

impl Adapter for WebNotify {
    fn name(&self) -> &'static str {
        "web-notify"
    }
    fn covers(&self) -> &'static [&'static str] {
        &["messenger", "whatsapp", "x"]
    }
    fn priority(&self) -> u8 {
        10
    }
    fn caps(&self) -> Caps {
        Caps {
            open_chat: true,
            ..Caps::default()
        }
    }
    fn start(&mut self, sink: Sink) {
        sink(Event::Health {
            adapter: self.name(),
            up: true,
            detail: String::new(),
        });
    }
}

/// A page notification as an inbox message: the title names the chat (Messenger, WhatsApp and X
/// all put the person or group there), the body is the preview.
/// `note`: the CDP session, the page's load and the notification's index in it.
pub fn web_message(
    service: &str,
    (session, page, index): (&str, &str, u64),
    title: &str,
    body: &str,
    at_ms: i64,
) -> Message {
    Message {
        service: service.to_string(),
        adapter: "web-notify",
        // A reload keeps the session and counts from 0 again: the load tells them apart.
        key: format!("{session}/{page}/{index}"),
        at_ms,
        chat: Chat {
            id: None,
            name: title.to_string(),
        },
        sender: None,
        text: body.to_string(),
        outgoing: false,
        open: Open::WebNotification {
            session: session.to_string(),
            page: page.to_string(),
            index,
        },
    }
}

struct Entry {
    adapter: Box<dyn Adapter>,
    up: bool,
    detail: String,
}

pub struct Inbox {
    entries: Vec<Entry>,
    /// Oldest first.
    messages: VecDeque<Message>,
    seen: HashSet<(&'static str, String)>,
    /// Services the user does not want in the inbox.
    muted: HashSet<String>,
    feed: Option<PathBuf>,
    status: Option<PathBuf>,
    feed_lines: usize,
    /// Messages since the inbox was last looked at.
    pub unseen: u32,
}

impl Inbox {
    /// `files`: the feed and status files to write, or None to keep it all in memory.
    pub fn new(adapters: Vec<Box<dyn Adapter>>, files: Option<(PathBuf, PathBuf)>) -> Self {
        let (feed, status) = files.unzip();
        if let Some(f) = &feed {
            // A feed from an earlier run in this session is picked up, so the inbox does not
            // start empty after a restart.
            let _ = create_private(f, false);
        }
        let mut inbox = Inbox {
            entries: adapters
                .into_iter()
                .map(|adapter| Entry {
                    adapter,
                    up: false,
                    detail: String::new(),
                })
                .collect(),
            messages: VecDeque::new(),
            seen: HashSet::new(),
            muted: HashSet::new(),
            feed,
            status,
            feed_lines: 0,
            unseen: 0,
        };
        inbox.load();
        inbox
    }

    pub fn start(&mut self, sink: Sink) {
        for e in &mut self.entries {
            e.adapter.start(sink.clone());
        }
        self.write_status();
    }

    /// Stops every adapter. The feed stays for the next run; the state goes, so
    /// `chathub --inbox --status` does not say a stopped adapter still watches.
    pub fn stop(&mut self) {
        for e in &mut self.entries {
            e.adapter.stop();
        }
        if let Some(path) = &self.status {
            let _ = std::fs::remove_file(path);
        }
    }

    /// A muted service's messages leave the list and the feed, and new ones are not kept.
    pub fn set_muted(&mut self, service: &str, muted: bool) {
        if !muted {
            self.muted.remove(service);
            return;
        }
        self.muted.insert(service.to_string());
        let before = self.messages.len();
        self.messages.retain(|m| m.service != service);
        if self.messages.len() != before {
            self.seen = self
                .messages
                .iter()
                .map(|m| (m.adapter, m.key.clone()))
                .collect();
            self.rewrite_feed();
        }
    }

    /// The adapter whose messages are kept for a service now.
    pub fn owner(&self, service: &str) -> Option<&'static str> {
        self.entries
            .iter()
            .filter(|e| e.up && e.adapter.covers().contains(&service))
            .max_by_key(|e| e.adapter.priority())
            .map(|e| e.adapter.name())
    }

    /// Newest first.
    pub fn recent(&self, n: usize) -> impl Iterator<Item = &Message> {
        self.messages.iter().rev().take(n)
    }

    pub fn len(&self) -> usize {
        self.messages.len()
    }

    /// The adapters and their state: (name, up, detail, services owned now).
    pub fn adapters(&self) -> Vec<(&'static str, bool, String, Vec<&'static str>)> {
        self.entries
            .iter()
            .map(|e| {
                let owned = e
                    .adapter
                    .covers()
                    .iter()
                    .copied()
                    .filter(|s| self.owner(s) == Some(e.adapter.name()))
                    .collect();
                (e.adapter.name(), e.up, e.detail.clone(), owned)
            })
            .collect()
    }

    /// Takes an event from an adapter; true when what the inbox shows changed.
    pub fn accept(&mut self, ev: Event) -> bool {
        match ev {
            Event::Health {
                adapter,
                up,
                detail,
            } => {
                let Some(e) = self
                    .entries
                    .iter_mut()
                    .find(|e| e.adapter.name() == adapter)
                else {
                    return false;
                };
                if e.up == up && e.detail == detail {
                    return false;
                }
                eprintln!(
                    "[inbox] {adapter} {}{}",
                    if up { "up" } else { "down" },
                    if detail.is_empty() {
                        String::new()
                    } else {
                        format!(": {detail}")
                    }
                );
                e.up = up;
                e.detail = detail;
                self.write_status();
                true
            }
            Event::Message(m) => {
                if self.muted.contains(&m.service) || self.owner(&m.service) != Some(m.adapter) {
                    return false;
                }
                if !self.seen.insert((m.adapter, m.key.clone())) {
                    return false;
                }
                self.append(&m);
                if !m.outgoing {
                    self.unseen += 1;
                }
                self.messages.push_back(m);
                if self.messages.len() > KEEP {
                    let old = self.messages.pop_front().unwrap();
                    self.seen.remove(&(old.adapter, old.key));
                }
                // The file is trimmed back to what is in memory once it has grown to four
                // times that.
                if self.feed_lines > KEEP * 4 {
                    self.rewrite_feed();
                }
                true
            }
        }
    }

    fn append(&mut self, m: &Message) {
        let Some(path) = &self.feed else { return };
        let line = to_json(m).to_string();
        if let Ok(mut f) = create_private(path, false) {
            let _ = writeln!(f, "{line}");
        }
        self.feed_lines += 1;
    }

    /// The feed, written again from what is in memory.
    fn rewrite_feed(&mut self) {
        let Some(path) = &self.feed else { return };
        let all: String = self
            .messages
            .iter()
            .map(|m| to_json(m).to_string() + "\n")
            .collect();
        let tmp = path.with_extension("jsonl.tmp");
        if create_private(&tmp, true)
            .and_then(|mut f| f.write_all(all.as_bytes()))
            .and_then(|_| std::fs::rename(&tmp, path))
            .is_ok()
        {
            self.feed_lines = self.messages.len();
        }
    }

    fn load(&mut self) {
        let Some(path) = &self.feed else { return };
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        for line in text.lines() {
            self.feed_lines += 1;
            let Some(m) = serde_json::from_str::<Value>(line)
                .ok()
                .and_then(|v| from_json(&v))
            else {
                continue;
            };
            if self.seen.insert((m.adapter, m.key.clone())) {
                self.messages.push_back(m);
            }
        }
        while self.messages.len() > KEEP {
            let old = self.messages.pop_front().unwrap();
            self.seen.remove(&(old.adapter, old.key));
        }
    }

    fn write_status(&self) {
        let Some(path) = &self.status else { return };
        let adapters: Vec<Value> = self
            .entries
            .iter()
            .map(|e| {
                let c = e.adapter.caps();
                json!({
                    "name": e.adapter.name(),
                    "covers": e.adapter.covers(),
                    "priority": e.adapter.priority(),
                    "up": e.up,
                    "detail": e.detail,
                    "caps": {
                        "chat_ids": c.chat_ids, "full_text": c.full_text,
                        "every_message": c.every_message, "history": c.history,
                        "reply": c.reply, "open_chat": c.open_chat,
                    },
                })
            })
            .collect();
        let services: HashSet<&str> = self
            .entries
            .iter()
            .flat_map(|e| e.adapter.covers().iter().copied())
            .collect();
        let owners: HashMap<&str, Option<&str>> =
            services.into_iter().map(|s| (s, self.owner(s))).collect();
        let body = json!({ "adapters": adapters, "owners": owners }).to_string();
        let tmp = path.with_extension("json.tmp");
        if create_private(&tmp, true)
            .and_then(|mut f| f.write_all(body.as_bytes()))
            .is_ok()
        {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

/// Opens a file for appending (or truncated), created 0600: the feed holds message text.
fn create_private(path: &PathBuf, truncate: bool) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .create(true)
        .append(!truncate)
        .write(true)
        .truncate(truncate)
        .mode(0o600)
        .open(path)
}

/// The feed file of the Chathub on this socket.
pub fn feed_path(socket: &str) -> PathBuf {
    crate::control::path(socket).with_extension("inbox.jsonl")
}

pub fn status_path(socket: &str) -> PathBuf {
    crate::control::path(socket).with_extension("inbox.json")
}

pub fn to_json(m: &Message) -> Value {
    let mut v = json!({
        "at": m.at_ms,
        "service": m.service,
        "adapter": m.adapter,
        "key": m.key,
        "chat": m.chat.name,
        "chat_id": m.chat.id,
        "sender": m.sender,
        "text": m.text,
        "outgoing": m.outgoing,
    });
    if let Open::WebNotification {
        session,
        page,
        index,
    } = &m.open
    {
        v["open"] = json!({ "session": session, "page": page, "index": index });
    }
    v
}

pub fn from_json(v: &Value) -> Option<Message> {
    let s = |k: &str| v[k].as_str().map(str::to_string);
    let adapter = match v["adapter"].as_str()? {
        "web-notify" => "web-notify",
        "desktop-notify" => "desktop-notify",
        "zalo-cli" => "zalo-cli",
        _ => "other",
    };
    Some(Message {
        service: s("service")?,
        adapter,
        key: s("key")?,
        at_ms: v["at"].as_i64()?,
        chat: Chat {
            id: s("chat_id"),
            name: s("chat").unwrap_or_default(),
        },
        sender: s("sender"),
        text: s("text").unwrap_or_default(),
        outgoing: v["outgoing"].as_bool().unwrap_or(false),
        // A page notification from an earlier run cannot be clicked any more.
        open: Open::Service,
    })
}

// ---- process adapters -------------------------------------------------------------------------

/// A helper process an adapter reads line by line: started again after it exits (waiting
/// longer each time it fails quickly), stopped with `stop`, and stopped by the kernel if Chathub
/// dies first.
pub struct Watcher {
    stop: Arc<AtomicBool>,
    pid: Arc<AtomicU32>,
}

/// How long a helper must run before its adapter counts as up: one that cannot work (no Zalo
/// running, no session bus) exits sooner.
const SETTLE: Duration = Duration::from_secs(3);

impl Watcher {
    /// `command` builds the process each time; `line` turns each line of its output into
    /// events.
    pub fn start(
        adapter: &'static str,
        sink: Sink,
        command: impl Fn() -> Option<Command> + Send + 'static,
        line: impl Fn(&str, &Sink) + Send + 'static,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let pid = Arc::new(AtomicU32::new(0));
        let (stop2, pid2) = (stop.clone(), pid.clone());
        let generation = Arc::new(AtomicU64::new(0));
        let _ = std::thread::Builder::new()
            .name(format!("inbox-{adapter}"))
            .spawn(move || {
                let mut backoff = Duration::from_secs(5);
                while !stop2.load(Ordering::SeqCst) {
                    let down = |detail: String| {
                        sink(Event::Health {
                            adapter,
                            up: false,
                            detail,
                        })
                    };
                    let Some(mut cmd) = command() else {
                        down("not installed".into());
                        sleep_unless(&stop2, Duration::from_secs(60));
                        continue;
                    };
                    cmd.stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped());
                    crate::supervisor::die_with_parent(&mut cmd);
                    let started = std::time::Instant::now();
                    let mut child = match cmd.spawn() {
                        Ok(c) => c,
                        Err(e) => {
                            down(e.to_string());
                            sleep_unless(&stop2, Duration::from_secs(60));
                            continue;
                        }
                    };
                    pid2.store(child.id(), Ordering::SeqCst);
                    let this = generation.fetch_add(1, Ordering::SeqCst) + 1;
                    {
                        let (generation, sink, pid2) =
                            (generation.clone(), sink.clone(), pid2.clone());
                        let id = child.id();
                        let _ = std::thread::Builder::new()
                            .name(format!("inbox-{adapter}-settle"))
                            .spawn(move || {
                                std::thread::sleep(SETTLE);
                                if generation.load(Ordering::SeqCst) == this
                                    && pid2.load(Ordering::SeqCst) == id
                                {
                                    sink(Event::Health {
                                        adapter,
                                        up: true,
                                        detail: String::new(),
                                    });
                                }
                            });
                    }
                    // Only the last line of stderr is kept: it says why the helper stopped.
                    let err = Arc::new(Mutex::new(String::new()));
                    if let Some(stderr) = child.stderr.take() {
                        let err = err.clone();
                        let _ = std::thread::Builder::new()
                            .name(format!("inbox-{adapter}-stderr"))
                            .spawn(move || {
                                for l in BufReader::new(stderr).lines() {
                                    let Ok(l) = l else { break };
                                    if !l.trim().is_empty() {
                                        *err.lock().unwrap() = l;
                                    }
                                }
                            });
                    }
                    if let Some(out) = child.stdout.take() {
                        for l in BufReader::new(out).lines() {
                            let Ok(l) = l else { break };
                            // A line the adapter cannot read must not end the watch with the
                            // helper still running and the adapter still counted as up.
                            let read = std::panic::AssertUnwindSafe(|| line(&l, &sink));
                            if std::panic::catch_unwind(read).is_err() {
                                eprintln!("[inbox] {adapter}: could not read a line, skipped");
                            }
                        }
                    }
                    let status = child.wait();
                    pid2.store(0, Ordering::SeqCst);
                    generation.fetch_add(1, Ordering::SeqCst);
                    if stop2.load(Ordering::SeqCst) {
                        break;
                    }
                    // Give the stderr reader a moment to finish.
                    std::thread::sleep(Duration::from_millis(50));
                    let tail = err.lock().unwrap().trim().to_string();
                    let detail = match (tail.is_empty(), status) {
                        (false, _) => tail,
                        (true, Ok(s)) => format!("exited ({s})"),
                        (true, Err(e)) => e.to_string(),
                    };
                    down(detail);
                    if started.elapsed() > Duration::from_secs(60) {
                        backoff = Duration::from_secs(5);
                    } else {
                        backoff = (backoff * 2).min(Duration::from_secs(120));
                    }
                    sleep_unless(&stop2, backoff);
                }
            });
        Watcher { stop, pid }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let pid = self.pid.load(Ordering::SeqCst);
        if pid != 0 {
            crate::supervisor::terminate(pid);
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn sleep_unless(stop: &AtomicBool, d: Duration) {
    let step = Duration::from_millis(200);
    let mut waited = Duration::ZERO;
    while waited < d && !stop.load(Ordering::SeqCst) {
        std::thread::sleep(step);
        waited += step;
    }
}

// ---- time -------------------------------------------------------------------------------------

/// "2026-12-07T03:04:05.123Z" (or with "+07:00") as ms since the epoch.
pub fn parse_iso_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, sec) = (
        n(0..4)?,
        n(5..7)?,
        n(8..10)?,
        n(11..13)?,
        n(14..16)?,
        n(17..19)?,
    );
    let mut rest = &s[19..];
    let mut ms = 0;
    if let Some(frac) = rest.strip_prefix('.') {
        let digits: String = frac.chars().take_while(char::is_ascii_digit).collect();
        rest = &frac[digits.len()..];
        ms = format!("{digits:0<3}")[..3].parse().ok()?;
    }
    let offset_min = match rest {
        "" | "Z" => 0,
        o if o.len() == 6 && (o.starts_with('+') || o.starts_with('-')) => {
            let part = |r: std::ops::Range<usize>| o.get(r)?.parse::<i64>().ok();
            let v = part(1..3)? * 60 + part(4..6)?;
            if o.starts_with('-') { -v } else { v }
        }
        _ => return None,
    };
    // Days from 1970-01-01 (Howard Hinnant's days_from_civil).
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(((days * 24 + h) * 60 + mi - offset_min) * 60_000 + sec * 1000 + ms)
}

/// Local time: (year, month, day, hour, minute).
pub fn local(ms: i64) -> (i32, u32, u32, u32, u32) {
    let t = (ms / 1000) as libc::time_t;
    // SAFETY: localtime_r writes only the tm it is given.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    (
        tm.tm_year + 1900,
        (tm.tm_mon + 1) as u32,
        tm.tm_mday as u32,
        tm.tm_hour as u32,
        tm.tm_min as u32,
    )
}

/// Notification bodies may carry the little markup the spec allows (<b>, <i>, <a>) and its
/// entities: plain text for the inbox.
pub fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An adapter that only covers services: the tests send its events by hand.
    struct Fake(&'static str, &'static [&'static str], u8);

    impl Adapter for Fake {
        fn name(&self) -> &'static str {
            self.0
        }
        fn covers(&self) -> &'static [&'static str] {
            self.1
        }
        fn priority(&self) -> u8 {
            self.2
        }
        fn caps(&self) -> Caps {
            Caps::default()
        }
        fn start(&mut self, _: Sink) {}
    }

    fn msg(adapter: &'static str, service: &str, key: &str) -> Event {
        Event::Message(Message {
            service: service.into(),
            adapter,
            key: key.into(),
            at_ms: 1,
            chat: Chat {
                id: None,
                name: "A".into(),
            },
            sender: None,
            text: format!("{adapter} {key}"),
            outgoing: false,
            open: Open::Service,
        })
    }

    fn health(adapter: &'static str, up: bool) -> Event {
        Event::Health {
            adapter,
            up,
            detail: String::new(),
        }
    }

    #[test]
    fn keeps_one_adapter_per_service_and_falls_back() {
        let mut inbox = Inbox::new(
            vec![
                Box::new(Fake("desktop-notify", &["zalo", "slack"], 10)),
                Box::new(Fake("zalo-cli", &["zalo"], 50)),
            ],
            None,
        );
        // Nothing is up: nothing is kept.
        assert!(!inbox.accept(msg("desktop-notify", "zalo", "1")));
        inbox.accept(health("desktop-notify", true));
        assert_eq!(inbox.owner("zalo"), Some("desktop-notify"));
        assert!(inbox.accept(msg("desktop-notify", "zalo", "1")));
        // zalo-cli comes up: it owns Zalo, the notification of the same message is dropped.
        inbox.accept(health("zalo-cli", true));
        assert_eq!(inbox.owner("zalo"), Some("zalo-cli"));
        assert_eq!(inbox.owner("slack"), Some("desktop-notify"));
        assert!(inbox.accept(msg("zalo-cli", "zalo", "m2")));
        assert!(!inbox.accept(msg("desktop-notify", "zalo", "2")));
        assert!(inbox.accept(msg("desktop-notify", "slack", "3")));
        // Seen twice, kept once.
        assert!(!inbox.accept(msg("zalo-cli", "zalo", "m2")));
        // zalo-cli stops (Zalo closed): the notifications count again.
        inbox.accept(health("zalo-cli", false));
        assert!(inbox.accept(msg("desktop-notify", "zalo", "4")));
        let texts: Vec<_> = inbox.recent(10).map(|m| m.text.clone()).collect();
        assert_eq!(
            texts,
            [
                "desktop-notify 4",
                "desktop-notify 3",
                "zalo-cli m2",
                "desktop-notify 1"
            ]
        );
        assert_eq!(inbox.unseen, 4);
        let owned: Vec<_> = inbox.adapters().into_iter().map(|a| (a.0, a.3)).collect();
        assert_eq!(
            owned,
            [
                ("desktop-notify", vec!["zalo", "slack"]),
                ("zalo-cli", vec![])
            ]
        );
    }

    #[test]
    fn leaves_out_muted_services() {
        let mut inbox = Inbox::new(vec![Box::new(Fake("a", &["slack", "zalo"], 1))], None);
        inbox.accept(health("a", true));
        inbox.set_muted("slack", true);
        assert!(!inbox.accept(msg("a", "slack", "1")));
        assert!(inbox.accept(msg("a", "zalo", "2")));
        inbox.set_muted("slack", false);
        assert!(inbox.accept(msg("a", "slack", "3")));
    }

    #[test]
    fn writes_a_private_feed_that_survives_a_restart() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::testutil::tempdir("inbox");
        let files = (dir.join("feed.jsonl"), dir.join("status.json"));
        let adapters = || -> Vec<Box<dyn Adapter>> {
            vec![
                Box::new(Fake("zalo-cli", &["zalo"], 50)),
                Box::new(WebNotify),
            ]
        };
        let mut inbox = Inbox::new(adapters(), Some(files.clone()));
        inbox.accept(health("zalo-cli", true));
        inbox.accept(health("web-notify", true));
        inbox.accept(msg("zalo-cli", "zalo", "1"));
        inbox.accept(Event::Message(web_message(
            "x",
            ("S", "p1", 3),
            "Bình",
            "hi",
            5,
        )));
        // The page reloaded: its notes count from 0 again, and are new messages.
        inbox.accept(Event::Message(web_message(
            "x",
            ("S", "p2", 3),
            "Bình",
            "again",
            6,
        )));
        let mode = std::fs::metadata(&files.0).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let status: Value =
            serde_json::from_str(&std::fs::read_to_string(&files.1).unwrap()).unwrap();
        assert_eq!(status["owners"]["zalo"], "zalo-cli");
        assert_eq!(status["adapters"][0]["up"], true);

        let again = Inbox::new(adapters(), Some(files.clone()));
        let texts: Vec<_> = again.recent(5).map(|m| m.text.clone()).collect();
        assert_eq!(texts, ["again", "hi", "zalo-cli 1"]);
        // A page notification from the run before cannot be clicked any more.
        assert_eq!(again.recent(1).next().unwrap().open, Open::Service);
        // Stopped: no state left that says the adapters still watch.
        let mut again = again;
        again.stop();
        assert!(!files.1.exists());
    }

    #[test]
    fn a_muted_service_leaves_the_list_and_the_feed() {
        let dir = crate::testutil::tempdir("inbox-mute");
        let files = (dir.join("feed.jsonl"), dir.join("status.json"));
        let mut inbox = Inbox::new(
            vec![
                Box::new(Fake("zalo-cli", &["zalo"], 50)),
                Box::new(WebNotify),
            ],
            Some(files.clone()),
        );
        inbox.accept(health("zalo-cli", true));
        inbox.accept(health("web-notify", true));
        inbox.accept(msg("zalo-cli", "zalo", "1"));
        inbox.accept(Event::Message(web_message(
            "x",
            ("S", "p", 0),
            "Bình",
            "hi",
            5,
        )));
        inbox.set_muted("zalo", true);
        let texts: Vec<_> = inbox.recent(5).map(|m| m.text.clone()).collect();
        assert_eq!(texts, ["hi"]);
        let feed = std::fs::read_to_string(&files.0).unwrap();
        assert_eq!(feed.lines().count(), 1, "{feed}");
        assert!(!inbox.accept(msg("zalo-cli", "zalo", "2")));
    }

    #[test]
    fn reads_times_and_markup() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_iso_ms("2026-12-07T03:04:05.123Z"),
            Some(1_796_612_645_123)
        );
        assert_eq!(
            parse_iso_ms("2026-12-07T10:04:05+07:00"),
            Some(1_796_612_645_000)
        );
        assert_eq!(parse_iso_ms("yesterday"), None);
        // Not an offset, and not ASCII: refused, not a panic.
        assert_eq!(parse_iso_ms("2026-12-07T03:04:05+0é12"), None);
        assert_eq!(
            plain("<b>Bình</b>: a &lt; b &amp;&amp; c"),
            "Bình: a < b && c"
        );
    }
}
