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
//! | `zalo-cli` | zalo | 50 | `zalo-cli watch --json`; history and reply (`zalo.rs`) |
//! | `slack-cli` | slack | 50 | `slack-cli --json watch`; history and reply (`slack.rs`) |
//! | `telegram-cli` | telegram | 50 | `telegram-cli --json watch` (TDLib); history and reply (`telegram.rs`) |
//!
//! A port of a service to a real API is one more adapter with a higher priority: nothing else
//! changes.
//!
//! The feed is a JSON Lines file next to the control socket (`feed_path`), private to the user
//! and gone at logout ($XDG_RUNTIME_DIR), with the adapters' state beside it (`status_path`).
//! `chathub --inbox` reads both (`cli.rs`).

pub mod cli;
pub mod dbus;
pub mod slack;
pub mod telegram;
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

/// What an adapter can do. `history` and `reply` come with `Adapter::actions`; the inbox shows a
/// chat's history and a reply field only where they are true and the chat has an id.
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
    /// What it can do for one chat (read back, reply), when its `caps` say so.
    fn actions(&self) -> Option<Arc<dyn Actions>> {
        None
    }
}

/// An adapter's work on one chat, by the chat's id (`Chat::id` of its messages). Each call
/// blocks until done, so the inbox makes it on a thread of its own.
pub trait Actions: Send + Sync {
    /// The last `n` messages of the chat, oldest first.
    fn history(&self, chat: &str, n: usize) -> Result<Vec<Message>, String>;
    /// Sends `text` (maybe several lines) to the chat; Ok once the service took it.
    fn send(&self, chat: &str, text: &str) -> Result<(), String>;
}

/// In PATH, or in ~/.local/bin where zalo-linux and Settings → Zalo CLI / Slack CLI put the tools
/// (a Chathub started from the app launcher may not have it in PATH).
pub fn find_in_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let local = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/bin"));
    std::env::split_paths(&path)
        .chain(local)
        .map(|d| d.join(program))
        .find(|p| p.is_file())
}

/// How long a CLI's read or send may take before it counts as failed.
pub const CLI_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a helper asked to stop (SIGTERM) has before it is killed.
const GRACE: Duration = Duration::from_secs(2);

/// Runs a helper to the end, with `stdin` written to it: its output, or why it failed (the last
/// line it printed, on stderr or else stdout, as zalo-cli and slack-cli report errors).
///
/// It runs in a process group of its own, so a helper past `timeout` is stopped with whatever it
/// started (a shell wrapper's child): SIGTERM, then SIGKILL after `GRACE`; what it left holding
/// the pipes after it exited gets SIGKILL after `GRACE`. The group's id is the helper's pid, and
/// the helper is reaped only after the last signal (its exit is seen with `WNOWAIT`), so the
/// kernel cannot have given that id to anyone else. The input is written and the output read on
/// threads of their own, so neither side can fill a pipe and stall the other.
pub fn run(cmd: Command, stdin: Option<&str>, timeout: Duration) -> Result<String, String> {
    run_helper(cmd, stdin, timeout).map_err(|e| match e {
        Failed::Said(e) => e,
        Failed::TimedOut => format!("no answer in {} s", timeout.as_secs()),
    })
}

/// `run` for a send: one stopped for taking too long may have gone before it was, and the user
/// must look in the chat before sending again.
pub fn run_send(cmd: Command, text: &str, timeout: Duration) -> Result<(), String> {
    run_helper(cmd, Some(text), timeout)
        .map(|_| ())
        .map_err(|e| match e {
            Failed::Said(e) => e,
            Failed::TimedOut => format!(
                "no answer in {} s; it may or may not have gone, look in the chat before \
                 sending again",
                timeout.as_secs()
            ),
        })
}

enum Failed {
    Said(String),
    TimedOut,
}

fn run_helper(mut cmd: Command, stdin: Option<&str>, timeout: Duration) -> Result<String, Failed> {
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .process_group(0);
    crate::supervisor::die_with_parent(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| Failed::Said(e.to_string()))?;
    let group = child.id() as i32;
    let signal = |sig| {
        // SAFETY: kill(2) on the group our child leads; it is not reaped before the last call,
        // so its pid (> 0, the group's id) is still ours.
        unsafe { libc::kill(-group, sig) };
    };
    // Whether it exited, leaving it unreaped.
    let exited = || -> std::io::Result<bool> {
        // SAFETY: a zeroed siginfo_t is valid; waitid only writes to it.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        // SAFETY: waitid(2) on our own child.
        if unsafe { libc::waitid(libc::P_PID, group as libc::id_t, &mut info, flags) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: waitid filled it in; si_pid is 0 when the child has not exited.
        Ok(unsafe { info.si_pid() } != 0)
    };
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let text = text.to_string();
        let _ = std::thread::Builder::new()
            .name("inbox-run-stdin".into())
            .spawn(move || {
                let _ = pipe.write_all(text.as_bytes());
            });
    }
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("inbox-run-output".into())
            .spawn(move || {
                let mut buf = Vec::new();
                if let Some(mut p) = pipe {
                    let _ = p.read_to_end(&mut buf);
                }
                let _ = tx.send(String::from_utf8_lossy(&buf).into_owned());
            });
        rx
    };
    let stdout = read(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = read(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );

    let started = std::time::Instant::now();
    let mut timed_out = false;
    loop {
        match exited() {
            Ok(true) => break,
            Ok(false) => {}
            Err(_) => {
                // Cannot tell: stop it rather than wait on it for ever below.
                signal(libc::SIGKILL);
                break;
            }
        }
        let waited = started.elapsed();
        if waited > timeout + GRACE {
            signal(libc::SIGKILL);
            break;
        }
        if waited > timeout && !timed_out {
            timed_out = true;
            signal(libc::SIGTERM);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // What it left behind still holding the pipes is stopped too, after a moment.
    let collect = |rx: std::sync::mpsc::Receiver<String>| {
        rx.recv_timeout(GRACE).or_else(|_| {
            signal(libc::SIGKILL);
            rx.recv_timeout(GRACE)
        })
    };
    let stdout = collect(stdout).unwrap_or_default();
    let stderr = collect(stderr).unwrap_or_default();
    let status = child.wait().map_err(|e| Failed::Said(e.to_string()));
    if timed_out {
        return Err(Failed::TimedOut);
    }
    let status = status?;
    if status.success() {
        return Ok(stdout);
    }
    let last = |s: &str| {
        s.lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(str::to_string)
    };
    Err(Failed::Said(
        last(&stderr)
            .or_else(|| last(&stdout))
            .unwrap_or_else(|| format!("exited ({status})")),
    ))
}

/// A chat as the inbox lists it: its newest message, and how to tell its messages.
#[derive(Clone, Debug, PartialEq)]
pub struct Conversation {
    /// `service` and the chat's id (or its name when the adapter has no id): see `convo_key`.
    pub key: String,
    pub service: String,
    pub adapter: &'static str,
    pub chat: Chat,
    pub last: Message,
    /// Incoming messages since the inbox was last looked at.
    pub unseen: u32,
}

/// Which conversation a message belongs to.
pub fn convo_key(m: &Message) -> String {
    match &m.chat.id {
        Some(id) => format!("{}\u{1f}{}\u{1f}{id}", m.service, m.adapter),
        None => format!("{}\u{1f}\u{1f}{}", m.service, m.chat.name),
    }
}

/// A conversation as the inbox shows it: what the adapter read back and what came in since,
/// each message once, oldest first.
pub fn merge(history: &[Message], live: Vec<Message>) -> Vec<Message> {
    let mut seen: HashSet<(&'static str, String)> = HashSet::new();
    let mut all: Vec<Message> = history
        .iter()
        .cloned()
        .chain(live)
        .filter(|m| seen.insert((m.adapter, m.key.clone())))
        .collect();
    all.sort_by_key(|m| m.at_ms);
    all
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
    /// Incoming messages per conversation since it was last opened.
    unread: HashMap<String, u32>,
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
            unread: HashMap::new(),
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
        // The badge counts the newest incoming messages; those of this service leave it.
        let gone = self
            .messages
            .iter()
            .rev()
            .filter(|m| !m.outgoing)
            .take(self.unseen as usize)
            .filter(|m| m.service == service)
            .count() as u32;
        self.unseen -= gone;
        let prefix = format!("{service}\u{1f}");
        self.unread.retain(|k, _| !k.starts_with(&prefix));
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

    /// One row per chat, the newest first.
    pub fn conversations(&self) -> Vec<Conversation> {
        let mut out: Vec<Conversation> = Vec::new();
        let mut at: HashMap<String, usize> = HashMap::new();
        for m in self.messages.iter().rev() {
            let key = convo_key(m);
            if at.contains_key(&key) {
                continue;
            }
            at.insert(key.clone(), out.len());
            out.push(Conversation {
                unseen: self.unread.get(&key).copied().unwrap_or(0),
                key,
                service: m.service.clone(),
                adapter: m.adapter,
                chat: m.chat.clone(),
                last: m.clone(),
            });
        }
        out
    }

    /// The messages of one conversation the inbox has, oldest first.
    pub fn thread(&self, key: &str) -> Vec<Message> {
        self.messages
            .iter()
            .filter(|m| convo_key(m) == key)
            .cloned()
            .collect()
    }

    /// The conversation was opened: its messages count as read.
    pub fn mark_read(&mut self, key: &str) {
        self.unread.remove(key);
    }

    /// What the adapter can do, whether or not it has actions (opening a page's chat needs none).
    pub fn caps(&self, adapter: &str) -> Option<Caps> {
        let e = self.entries.iter().find(|e| e.adapter.name() == adapter)?;
        Some(e.adapter.caps())
    }

    /// What an adapter can do and its work on chats, if it has any.
    pub fn actions(&self, adapter: &str) -> Option<(Caps, Arc<dyn Actions>)> {
        let e = self.entries.iter().find(|e| e.adapter.name() == adapter)?;
        Some((e.adapter.caps(), e.adapter.actions()?))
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
                    *self.unread.entry(convo_key(&m)).or_default() += 1;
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
        "slack-cli" => "slack-cli",
        "telegram-cli" => "telegram-cli",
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

    /// An adapter that can read back and reply (it never does here).
    struct Talker;

    impl Adapter for Talker {
        fn name(&self) -> &'static str {
            "talker"
        }
        fn covers(&self) -> &'static [&'static str] {
            &["zalo"]
        }
        fn priority(&self) -> u8 {
            50
        }
        fn caps(&self) -> Caps {
            Caps {
                chat_ids: true,
                history: true,
                reply: true,
                ..Caps::default()
            }
        }
        fn start(&mut self, _: Sink) {}
        fn actions(&self) -> Option<Arc<dyn Actions>> {
            Some(Arc::new(Talker))
        }
    }

    impl Actions for Talker {
        fn history(&self, _: &str, _: usize) -> Result<Vec<Message>, String> {
            Ok(Vec::new())
        }
        fn send(&self, _: &str, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    fn in_chat(chat: &str, key: &str, at_ms: i64, outgoing: bool) -> Message {
        Message {
            service: "zalo".into(),
            adapter: "talker",
            key: key.into(),
            at_ms,
            chat: Chat {
                id: Some(chat.into()),
                name: format!("chat {chat}"),
            },
            sender: None,
            text: key.into(),
            outgoing,
            open: Open::Service,
        }
    }

    #[test]
    fn lists_conversations_with_what_is_not_read() {
        let mut inbox = Inbox::new(
            vec![
                Box::new(Talker),
                Box::new(Fake("a", &["slack"], 1)),
                Box::new(WebNotify),
            ],
            None,
        );
        inbox.accept(health("talker", true));
        for m in [
            in_chat("g1", "1", 10, false),
            in_chat("g2", "2", 20, false),
            in_chat("g1", "3", 30, false),
            in_chat("g1", "4", 40, true),
        ] {
            inbox.accept(Event::Message(m));
        }
        let convos = inbox.conversations();
        let rows: Vec<_> = convos
            .iter()
            .map(|c| (c.chat.name.as_str(), c.last.key.as_str(), c.unseen))
            .collect();
        // Newest first; the user's own message is not something to read.
        assert_eq!(rows, [("chat g1", "4", 2), ("chat g2", "2", 1)]);
        let keys: Vec<_> = inbox
            .thread(&convos[0].key)
            .into_iter()
            .map(|m| m.key)
            .collect();
        assert_eq!(keys, ["1", "3", "4"]);
        inbox.mark_read(&convos[0].key);
        assert_eq!(inbox.conversations()[0].unseen, 0);
        assert_eq!(inbox.conversations()[1].unseen, 1);
        // The same chat name with no id on another adapter is another conversation.
        assert_ne!(convo_key(&in_chat("g1", "x", 0, false)), convos[1].key);

        // Turned off and on again: what was not read before does not count any more, nor on
        // the inbox button.
        assert_eq!(inbox.unseen, 3);
        inbox.set_muted("zalo", true);
        assert_eq!(inbox.unseen, 0);
        inbox.set_muted("zalo", false);
        inbox.accept(Event::Message(in_chat("g2", "5", 50, false)));
        assert_eq!(inbox.conversations()[0].unseen, 1);

        let (caps, actions) = inbox.actions("talker").unwrap();
        assert!(caps.reply && caps.history);
        assert_eq!(actions.send("g1", "hi"), Ok(()));
        assert!(inbox.actions("a").is_none());
        assert!(inbox.actions("nobody").is_none());
        // A page's chat opens from the inbox with no actions: what the reply hint says.
        assert!(inbox.actions("web-notify").is_none());
        assert!(
            inbox
                .caps("web-notify")
                .is_some_and(|c| c.open_chat && !c.reply)
        );
        assert!(inbox.caps("nobody").is_none());
    }

    #[test]
    fn a_conversation_shows_each_message_once_in_time_order() {
        let history = vec![in_chat("g", "1", 10, false), in_chat("g", "2", 20, true)];
        let live = vec![in_chat("g", "3", 15, false), in_chat("g", "2", 20, true)];
        let keys: Vec<_> = merge(&history, live).into_iter().map(|m| m.key).collect();
        assert_eq!(keys, ["1", "3", "2"]);
    }

    /// The real zalo-cli and slack-cli, on the user's own chats only (Zalo's My Documents,
    /// Slack's DM with oneself): reads back, sends two lines, finds them in the history.
    /// Needs Zalo running, Slack signed in and telegram-cli signed in:
    /// `cargo test -- --ignored sends_to_my_own_chats`.
    #[test]
    #[ignore]
    fn sends_to_my_own_chats() {
        let stamp = format!(
            "chathub inbox test {}\ndòng 2: tiếng Việt, \"ngoặc\", $HOME, -n 5",
            crate::model::now_ms()
        );
        let found = |actions: &Arc<dyn Actions>, chat: &str| {
            (0..5).any(|_| {
                let hit = actions
                    .history(chat, 10)
                    .unwrap()
                    .iter()
                    .any(|m| m.outgoing && m.text == stamp);
                if !hit {
                    std::thread::sleep(Duration::from_secs(2));
                }
                hit
            })
        };

        let zalo = zalo::ZaloCli::new(None).actions().unwrap();
        // "me" is My Documents; the chat id the watch gives is its number.
        let mine = zalo.history("me", 3).unwrap();
        let id = mine[0].chat.id.clone().unwrap();
        assert_eq!(mine[0].chat.name, "My Documents");
        zalo.send(&id, &stamp).unwrap();
        assert!(found(&zalo, &id), "not in My Documents");

        let mut cmd = Command::new(find_in_path("slack-cli").unwrap());
        cmd.args(["--json", "read", "me", "-n", "1"]);
        let v: Value = serde_json::from_str(&run(cmd, None, CLI_TIMEOUT).unwrap()).unwrap();
        assert_eq!(v["chat"]["name"], "me");
        let chat = format!(
            "{}/{}",
            v["workspace"].as_str().unwrap(),
            v["chat"]["id"].as_str().unwrap()
        );
        let slack = slack::SlackCli::new(None).actions().unwrap();
        slack.send(&chat, &stamp).unwrap();
        assert!(found(&slack, &chat), "not in the DM with myself");

        // Saved Messages: "me" there is the chat with the user's own id.
        let program = std::env::var_os("CHATHUB_TELEGRAM_CLI_BIN").map(PathBuf::from);
        let mut cmd = Command::new(
            program
                .clone()
                .or_else(|| find_in_path("telegram-cli"))
                .unwrap(),
        );
        cmd.args(["--json", "read", "me", "-n", "1"]);
        let v: Value = serde_json::from_str(&run(cmd, None, CLI_TIMEOUT).unwrap()).unwrap();
        assert_eq!(v["chat"]["kind"], "saved");
        let chat = v["chat"]["id"].as_str().unwrap().to_string();
        let telegram = telegram::TelegramCli::new(program).actions().unwrap();
        telegram.send(&chat, &stamp).unwrap();
        assert!(found(&telegram, &chat), "not in Saved Messages");
    }

    #[test]
    fn runs_a_helper_with_its_input_and_says_why_it_failed() {
        let sh = |script: &str| {
            let mut c = Command::new("sh");
            c.args(["-c", script]);
            c
        };
        let t = Duration::from_secs(10);
        assert_eq!(
            run(sh("cat"), Some("xin chào\n-n 5"), t),
            Ok("xin chào\n-n 5".to_string())
        );
        assert_eq!(
            run(
                sh("echo out; echo first >&2; echo 'not signed in' >&2; exit 3"),
                None,
                t
            ),
            Err("not signed in".to_string())
        );
        assert_eq!(
            run(sh("echo 'Zalo is not running'; exit 1"), None, t),
            Err("Zalo is not running".to_string())
        );
        // A long input while the helper writes a lot first: no pipe fills up for good.
        let big = "x".repeat(300_000);
        let out = run(
            sh("head -c 300000 /dev/zero; cat >/dev/null; echo done"),
            Some(&big),
            t,
        );
        assert!(out.unwrap().ends_with("done\n"));

        let quick = Duration::from_millis(300);
        let stopped = |script: &str| {
            let started = std::time::Instant::now();
            let got = run(sh(script), None, quick);
            (got, started.elapsed())
        };
        // One that hangs is stopped; a send stopped so says it may have gone.
        let (got, took) = stopped("exec sleep 20");
        assert_eq!(got, Err("no answer in 0 s".to_string()));
        assert!(took < Duration::from_secs(2));
        let sent = run_send(sh("cat >/dev/null; exec sleep 20"), "hi", quick);
        assert!(sent.unwrap_err().contains("may or may not have gone"));
        assert_eq!(run_send(sh("cat >/dev/null"), "hi", quick), Ok(()));
        // One that ignores SIGTERM, with a child of its own: killed, both.
        let (got, took) = stopped("trap '' TERM; sleep 20; echo late");
        assert!(got.is_err());
        assert!(took < GRACE + Duration::from_secs(2), "{took:?}");
        // One that is done but left a child holding its output: not waited for.
        let (got, took) = stopped("sleep 20 & echo ok");
        assert_eq!(got, Ok("ok\n".to_string()));
        assert!(took < GRACE + Duration::from_secs(2), "{took:?}");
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
