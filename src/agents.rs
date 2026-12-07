//! AI agents in the web services: agent-browser, or any other DevTools client, reads and uses
//! Messenger, WhatsApp and X in Chathub. Off until the user turns it on in Settings.
//!
//! Chathub serves a WebSocket on 127.0.0.1 at a secret path (`chathub --cdp-url` prints it to
//! the same user) and carries each agent's messages over its own DevTools pipe, so Chromium still
//! opens no port. Every agent gets a browser session of its own (`Target.attachToBrowserTarget`):
//! its target discovery and auto-attach never change Chathub's. Commands that would break
//! Chathub or sign the user out are refused with an error the agent can read: closing the
//! browser or a service's window, new tabs, resizing the page, clearing cookies, leaving the
//! service's site. This keeps an agent from breaking Chathub by mistake; it is not a sandbox
//! (a page script can still do what the page can).

use std::collections::HashMap;
use std::io::{BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::web::WebService;

/// What "Copy example commands" in Settings puts on the clipboard.
pub const EXAMPLES: &str = "\
# agent-browser (npm i -g agent-browser) on the web chats in Chathub
ab() { agent-browser --cdp \"$(chathub --cdp-url)\" \"$@\"; }
ab tab                    # Messenger, WhatsApp, X: one tab each
ab tab t2                 # work in one of them
ab snapshot -i            # what is on the page, with refs (@e1, ...)
ab click @e3
ab fill @e5 \"text\"
ab screenshot /tmp/chat.png
";

/// Ids of the agents' commands on the pipe start here; Chathub's own count up from 1.
/// Chromium takes only ids that fit an i32, so the agents get the top half of that range.
const FIRST_ID: u64 = 1 << 30;
const LAST_ID: u64 = i32::MAX as u64;
/// Messages waiting for one agent before it counts as stuck and is let go.
const QUEUE: usize = 4096;
/// A larger message from an agent closes its connection.
const MAX_MESSAGE: usize = 64 << 20;
/// How long the browser has to give a new agent its session.
const ATTACH_TIMEOUT: Duration = Duration::from_secs(5);
/// Commands of one agent sent to the browser and not answered yet.
const MAX_IN_FLIGHT: usize = 1024;
/// A write to an agent that takes longer (it stopped reading) closes the connection.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// A service out of sight keeps drawing this long after an agent attached to it or sent a
/// command into it. agent-browser stays connected between commands, attached to every page.
const DRIVING: Duration = Duration::from_secs(30);

/// The service a page (DevTools target id) belongs to, if it is one of Chathub's.
pub type Lookup = Arc<dyn Fn(&str) -> Option<WebService> + Send + Sync>;

/// Shared by the UI (on/off, the address), the compositor's browser (up, gone, its messages)
/// and the connection threads.
#[derive(Clone, Default)]
pub struct Bridge {
    inner: Arc<Mutex<Inner>>,
}

#[derive(Default)]
struct Inner {
    listening: Option<Listening>,
    browser: Option<Browser>,
    clients: HashMap<u64, Client>,
    /// Our id of a command on the pipe → what to do with its reply.
    pending: HashMap<u64, Pending>,
    next_id: u64,
    next_client: u64,
}

struct Listening {
    port: u16,
    token: String,
    stop: Arc<AtomicBool>,
}

struct Browser {
    /// Chathub's DevTools pipe: whole messages, NUL-terminated by us.
    pipe: Sender<Vec<u8>>,
    lookup: Lookup,
}

struct Client {
    out: SyncSender<Frame>,
    stream: TcpStream,
    /// The agent's browser session: its messages without a session id go here.
    root: Option<String>,
    /// The agent's sessions on pages, frames and workers: session → (target, parent session).
    sessions: HashMap<String, (String, String)>,
    /// When it last attached to or sent a command into each of those sessions.
    used: HashMap<String, Instant>,
    /// Its commands sent to the browser and not answered yet.
    in_flight: usize,
}

enum Pending {
    Root {
        client: u64,
        done: Sender<Result<String, String>>,
    },
    Reply {
        client: u64,
        /// The agent's own id for the command.
        id: Value,
        /// The session it was sent on, unless the agent's browser session.
        session: Option<String>,
        /// `Target.attachToTarget`: the target, so the new session is the agent's.
        attaches: Option<String>,
    },
    Ignore,
}

enum Frame {
    Text(String),
    Pong(Vec<u8>),
    Close,
}

impl Bridge {
    /// Starts or stops the endpoint. Stopping it lets every agent go.
    pub fn set_enabled(&self, on: bool) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        if !on {
            let gone = inner.listening.take();
            for id in inner.clients.keys().copied().collect::<Vec<_>>() {
                inner.drop_client(id);
            }
            // A connection still on its way in sees `listening` gone and is turned away.
            drop(inner);
            if let Some(l) = gone {
                l.stop.store(true, Ordering::SeqCst);
                // accept() is blocking: a connection of our own wakes it to see the flag.
                let _ = TcpStream::connect_timeout(
                    &(Ipv4Addr::LOCALHOST, l.port).into(),
                    Duration::from_millis(200),
                );
            }
            return Ok(());
        }
        if inner.listening.is_some() {
            return Ok(());
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let token = token()?;
        let stop = Arc::new(AtomicBool::new(false));
        inner.listening = Some(Listening {
            port,
            token: token.clone(),
            stop: stop.clone(),
        });
        let bridge = self.clone();
        std::thread::Builder::new()
            .name("agents".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let Ok(stream) = stream else {
                        // Out of file descriptors, say: not a busy loop meanwhile.
                        std::thread::sleep(Duration::from_millis(100));
                        continue;
                    };
                    let (bridge, token) = (bridge.clone(), token.clone());
                    let _ = std::thread::Builder::new()
                        .name("agent".into())
                        .spawn(move || bridge.serve(stream, port, &token));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// The agents' address, while the endpoint is on.
    pub fn url(&self) -> Option<String> {
        let inner = self.inner.lock().unwrap();
        let l = inner.listening.as_ref()?;
        Some(format!(
            "ws://127.0.0.1:{}/devtools/browser/{}",
            l.port, l.token
        ))
    }

    pub fn port(&self) -> Option<u16> {
        self.inner
            .lock()
            .unwrap()
            .listening
            .as_ref()
            .map(|l| l.port)
    }

    /// The services an agent used in the last `DRIVING` (each at most once). Chromium moves the
    /// mouse and takes screenshots only when it draws, so the compositor keeps these drawing out
    /// of sight. Sessions an agent only holds (auto-attached, idle) do not count.
    pub fn driven(&self) -> Vec<String> {
        let (targets, lookup) = {
            let inner = self.inner.lock().unwrap();
            let Some(b) = inner.browser.as_ref().filter(|_| !inner.clients.is_empty()) else {
                return Vec::new();
            };
            // Sessions with a command still waiting: one may take longer than DRIVING (a wait
            // for something on the page).
            let busy: Vec<(u64, &str)> = inner
                .pending
                .values()
                .filter_map(|p| match p {
                    Pending::Reply {
                        client,
                        session: Some(s),
                        ..
                    } => Some((*client, s.as_str())),
                    _ => None,
                })
                .collect();
            let mut targets = Vec::new();
            for (&id, c) in &inner.clients {
                for s in c.sessions.keys() {
                    let recent = c.used.get(s).is_some_and(|t| t.elapsed() < DRIVING);
                    if !recent && !busy.contains(&(id, s.as_str())) {
                        continue;
                    }
                    // The session's page, and the pages it is inside (an iframe's service).
                    let mut s = s.as_str();
                    for _ in 0..=c.sessions.len() {
                        let Some((t, parent)) = c.sessions.get(s) else {
                            break;
                        };
                        targets.push(t.clone());
                        s = parent;
                    }
                }
            }
            (targets, b.lookup.clone())
        };
        // The lookup takes the web side's lock: never while holding the bridge's.
        let mut services: Vec<String> = targets
            .iter()
            .filter_map(|t| lookup(t))
            .map(|s| s.id)
            .collect();
        services.sort();
        services.dedup();
        services
    }

    /// The browser is up: agents' commands go down `pipe`.
    pub fn browser_up(&self, pipe: Sender<Vec<u8>>, lookup: Lookup) {
        let mut inner = self.inner.lock().unwrap();
        inner.browser = Some(Browser { pipe, lookup });
    }

    /// The browser exited: every session went with it, so every agent goes too.
    pub fn browser_gone(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.browser = None;
        for id in inner.clients.keys().copied().collect::<Vec<_>>() {
            inner.drop_client(id);
        }
        inner.pending.clear();
    }

    /// A message from the browser. True when it was an agent's (a reply to one of its commands,
    /// or an event in one of its sessions) and went to that agent; Chathub skips it.
    pub fn route(&self, msg: &Value) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if let Some(id) = msg["id"].as_u64() {
            if id < FIRST_ID {
                return false;
            }
            match inner.pending.remove(&id) {
                None | Some(Pending::Ignore) => {}
                Some(Pending::Root { client, done }) => {
                    let root = msg["result"]["sessionId"].as_str().map(str::to_string);
                    if let (Some(c), Some(r)) = (inner.clients.get_mut(&client), &root) {
                        c.root = Some(r.clone());
                    }
                    let _ = done.send(root.ok_or_else(|| msg["error"].to_string()));
                }
                Some(Pending::Reply {
                    client,
                    id,
                    session,
                    attaches,
                }) => {
                    if let Some(c) = inner.clients.get_mut(&client) {
                        c.in_flight = c.in_flight.saturating_sub(1);
                        if let Some(s) = &session {
                            c.mark_used(s);
                        }
                    }
                    let mut out = json!({ "id": id });
                    for k in ["result", "error"] {
                        if let Some(v) = msg.get(k) {
                            out[k] = v.clone();
                        }
                    }
                    if let Some(s) = &session {
                        out["sessionId"] = json!(s);
                    }
                    if let (Some(t), Some(sid), Some(c)) = (
                        attaches,
                        msg["result"]["sessionId"].as_str(),
                        inner.clients.get_mut(&client),
                    ) {
                        let parent = session.unwrap_or_else(|| c.root.clone().unwrap_or_default());
                        c.sessions.insert(sid.to_string(), (t, parent));
                        c.mark_used(sid);
                    }
                    inner.deliver(client, out);
                }
            }
            return true;
        }
        let Some(sid) = msg["sessionId"].as_str() else {
            // An agent's browser session announced to the pipe's own session: Chathub never
            // attaches to the browser target itself, so it is an agent's.
            return msg["method"] == "Target.attachedToTarget"
                && msg["params"]["targetInfo"]["type"] == "browser";
        };
        let Some((&client, c)) = inner
            .clients
            .iter_mut()
            .find(|(_, c)| c.root.as_deref() == Some(sid) || c.sessions.contains_key(sid))
        else {
            return false;
        };
        let p = &msg["params"];
        let mut detached = None;
        match msg["method"].as_str() {
            Some("Target.attachedToTarget") => {
                if let Some(child) = p["sessionId"].as_str() {
                    let target = p["targetInfo"]["targetId"].as_str().unwrap_or_default();
                    c.sessions
                        .insert(child.to_string(), (target.to_string(), sid.to_string()));
                }
            }
            Some("Target.detachedFromTarget") => {
                if let Some(child) = p["sessionId"].as_str() {
                    c.sessions.remove(child);
                    c.used.remove(child);
                    detached = Some(child.to_string());
                }
            }
            _ => {}
        }
        let mut out = msg.clone();
        if c.root.as_deref() == Some(sid)
            && let Some(o) = out.as_object_mut()
        {
            o.remove("sessionId");
        }
        inner.deliver(client, out);
        if let Some(child) = detached {
            inner.session_closed(client, &child);
        }
        true
    }

    /// One agent's connection, from its HTTP upgrade to its close.
    fn serve(&self, stream: TcpStream, port: u16, token: &str) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_nodelay(true);
        let Ok(write_half) = stream.try_clone() else {
            return;
        };
        let mut reader = BufReader::new(stream);
        let mut w = write_half;
        let head = match read_head(&mut reader) {
            Ok(h) => h,
            Err(_) => return,
        };
        // 127.0.0.1 is every user's: only programs running as the user get in, even one that
        // learned the secret (another user can read an agent's command line with `ps`). Asked
        // only of a request with the secret: reading the socket table costs more. The table is
        // read in pieces and may miss a socket once under churn.
        // SAFETY: geteuid has no preconditions.
        let me = unsafe { libc::geteuid() };
        let checked = check_upgrade(&head, port, token).and_then(|key| {
            let peer = reader.get_ref();
            match peer_uid(peer).or_else(|| peer_uid(peer)) {
                Some(uid) if uid == me => Ok(key),
                _ => Err("403 Forbidden"),
            }
        });
        let key = match checked {
            Ok(k) => k,
            Err(status) => {
                let _ = w.write_all(
                    format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .as_bytes(),
                );
                return;
            }
        };
        if self.inner.lock().unwrap().browser.is_none() {
            let body = "Chathub's web services are not running.";
            let _ = w.write_all(
                format!(
                    "HTTP/1.1 503 Service Unavailable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
            return;
        }
        let ok = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
            accept_key(&key)
        );
        if w.write_all(ok.as_bytes()).is_err() {
            return;
        }
        let _ = reader.get_ref().set_read_timeout(None);
        let _ = w.set_write_timeout(Some(WRITE_TIMEOUT));
        let (out, rx) = std::sync::mpsc::sync_channel::<Frame>(QUEUE);
        let Ok(shutdown) = w.try_clone() else { return };
        let id = {
            let mut inner = self.inner.lock().unwrap();
            // Access was turned off (or off and on again, with a new secret) while this one
            // was on its way in.
            if inner.listening.as_ref().is_none_or(|l| l.token != token) {
                let _ = shutdown.shutdown(Shutdown::Both);
                return;
            }
            inner.next_client += 1;
            let id = inner.next_client;
            inner.clients.insert(
                id,
                Client {
                    out: out.clone(),
                    stream: shutdown,
                    root: None,
                    sessions: HashMap::new(),
                    used: HashMap::new(),
                    in_flight: 0,
                },
            );
            id
        };
        // However this connection ends, even by a panic, the agent is let go.
        let _leave = Leave { bridge: self, id };
        let writer = std::thread::Builder::new()
            .name("agent-write".into())
            .spawn(move || {
                for f in rx {
                    let bytes = match &f {
                        Frame::Text(t) => frame(0x1, t.as_bytes()),
                        Frame::Pong(p) => frame(0xA, p),
                        Frame::Close => frame(0x8, &[]),
                    };
                    if w.write_all(&bytes).is_err() || matches!(f, Frame::Close) {
                        break;
                    }
                }
                let _ = w.shutdown(Shutdown::Both);
            });
        let attached = match writer {
            Ok(_) => self.attach(id),
            Err(e) => Err(e.to_string()),
        };
        if let Err(e) = attached {
            eprintln!("[agents] agent {id} turned away: {e}");
            return;
        }
        eprintln!("[agents] agent {id} connected");
        let mut part = None;
        loop {
            match read_message(&mut reader, &mut part) {
                Ok(Message::Text(t)) => {
                    if let Some(reply) = self.command(id, &t) {
                        self.inner.lock().unwrap().deliver(id, reply);
                    }
                }
                Ok(Message::Ping(p)) => {
                    let _ = out.try_send(Frame::Pong(p));
                }
                Ok(Message::Close) | Err(_) => break,
            }
        }
        eprintln!("[agents] agent {id} left");
    }

    /// Gives the agent its browser session; its commands wait in the socket until then.
    fn attach(&self, client: u64) -> Result<String, String> {
        let (done, wait) = std::sync::mpsc::channel();
        {
            let mut inner = self.inner.lock().unwrap();
            let our = inner.take_id();
            inner.pending.insert(our, Pending::Root { client, done });
            inner.send(
                json!({ "id": our, "method": "Target.attachToBrowserTarget", "params": {} }),
            )?;
        }
        wait.recv_timeout(ATTACH_TIMEOUT)
            .map_err(|_| "no browser session".to_string())?
    }

    /// One message from an agent: sent on to the browser (None), or refused with the error reply
    /// for the agent.
    fn command(&self, client: u64, text: &str) -> Option<Value> {
        let Ok(mut msg) = serde_json::from_str::<Value>(text) else {
            return Some(error(Value::Null, -32700, "Chathub: not JSON"));
        };
        let id = msg["id"].clone();
        let Some(method) = msg["method"].as_str().map(str::to_string) else {
            return Some(error(id, -32600, "Chathub: no method"));
        };
        if !id.is_u64() {
            return Some(error(id, -32600, "Chathub: no id"));
        }
        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
        if let Some(why) = refused(&method, &params) {
            return Some(error(id, -32000, &format!("Chathub: {method} {why}")));
        }
        let (session, target, lookup) = {
            let inner = self.inner.lock().unwrap();
            let c = inner.clients.get(&client)?;
            let root = c.root.clone()?;
            let (session, target) = match msg["sessionId"].as_str() {
                None => (root.clone(), None),
                Some(s) if s == root => (root.clone(), None),
                Some(s) => match c.sessions.get(s) {
                    Some((t, _)) => (s.to_string(), Some(t.clone())),
                    None => {
                        return Some(error(
                            id,
                            -32001,
                            &format!("Chathub: session {s} is not this agent's"),
                        ));
                    }
                },
            };
            if method == "Target.detachFromTarget" {
                let own = params["sessionId"]
                    .as_str()
                    .is_some_and(|s| c.sessions.contains_key(s));
                if !own {
                    return Some(error(
                        id,
                        -32000,
                        "Chathub: Target.detachFromTarget takes one of this agent's sessions (sessionId)",
                    ));
                }
            }
            let lookup = inner.browser.as_ref().map(|b| b.lookup.clone());
            (session, target, lookup)
        };
        // The service's page stays on the service's site, as its links do. Not a blank, data or
        // blob page either, which its links may open: Chathub would take it for the service.
        if method == "Page.navigate" {
            let url = params["url"].as_str().unwrap_or_default();
            let scheme = url
                .split_once(':')
                .map_or("", |(s, _)| s)
                .to_ascii_lowercase();
            let web = matches!(scheme.as_str(), "https" | "http" | "file");
            let svc = target.as_deref().zip(lookup).and_then(|(t, f)| f(t));
            if svc.is_some() && web && !plain_url(url) {
                return Some(error(
                    id,
                    -32000,
                    &format!(
                        "Chathub: Page.navigate to {url:?} is refused: no \\ or control characters in a URL, and no space or % in its host"
                    ),
                ));
            }
            if let Some(svc) = svc.filter(|s| !web || !s.keeps_inside(url)) {
                return Some(error(
                    id,
                    -32000,
                    &format!(
                        "Chathub: Page.navigate to {url} would leave {}: this page stays on {}",
                        svc.id, svc.url
                    ),
                ));
            }
        }
        let mut inner = self.inner.lock().unwrap();
        let c = inner.clients.get_mut(&client)?;
        let root = c.root.clone()?;
        // Chromium reads the pipe at its own pace: an agent that keeps sending without waiting
        // for replies is held to a number of commands in flight.
        if c.in_flight >= MAX_IN_FLIGHT {
            return Some(error(
                id,
                -32000,
                &format!("Chathub: {MAX_IN_FLIGHT} commands are waiting for the browser already"),
            ));
        }
        c.in_flight += 1;
        c.mark_used(&session);
        let our = inner.take_id();
        inner.pending.insert(
            our,
            Pending::Reply {
                client,
                id: id.clone(),
                session: (session != root).then(|| session.clone()),
                attaches: (method == "Target.attachToTarget")
                    .then(|| params["targetId"].as_str().unwrap_or_default().to_string()),
            },
        );
        msg["id"] = json!(our);
        msg["sessionId"] = json!(session);
        if let Err(e) = inner.send(msg) {
            inner.pending.remove(&our);
            if let Some(c) = inner.clients.get_mut(&client) {
                c.in_flight -= 1;
            }
            return Some(error(id, -32000, &format!("Chathub: {e}")));
        }
        None
    }
}

impl Client {
    /// The agent used one of its sessions now. Only a session it still has: one that closed
    /// meanwhile is not kept.
    fn mark_used(&mut self, session: &str) {
        if self.sessions.contains_key(session) {
            self.used.insert(session.to_string(), Instant::now());
        }
    }
}

/// Lets an agent go when its connection's thread ends, however it ends.
struct Leave<'a> {
    bridge: &'a Bridge,
    id: u64,
}

impl Drop for Leave<'_> {
    fn drop(&mut self) {
        let mut inner = self.bridge.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.drop_client(self.id);
    }
}

impl Inner {
    fn take_id(&mut self) -> u64 {
        // Starts over below i32::MAX; an id that old has long been answered.
        self.next_id = self.next_id % (LAST_ID - FIRST_ID) + 1;
        FIRST_ID + self.next_id
    }

    fn send(&self, msg: Value) -> Result<(), String> {
        let b = self
            .browser
            .as_ref()
            .ok_or("the web services are not running")?;
        let mut bytes = serde_json::to_vec(&msg).map_err(|e| e.to_string())?;
        bytes.push(0);
        b.pipe
            .send(bytes)
            .map_err(|_| "the web services are not running".to_string())
    }

    /// An agent's session closed (its page slept or was turned off, say): Chromium answers no
    /// command still waiting in it, so each gets an error and stops counting as in flight.
    fn session_closed(&mut self, client: u64, session: &str) {
        let waiting: Vec<u64> = self
            .pending
            .iter()
            .filter(|(_, p)| {
                matches!(p, Pending::Reply { client: c, session: Some(s), .. } if *c == client && s == session)
            })
            .map(|(&our, _)| our)
            .collect();
        for our in waiting {
            let Some(Pending::Reply { id, .. }) = self.pending.remove(&our) else {
                continue;
            };
            if let Some(c) = self.clients.get_mut(&client) {
                c.in_flight = c.in_flight.saturating_sub(1);
            }
            let mut reply = error(
                id,
                -32001,
                "Chathub: the session closed before the browser answered",
            );
            reply["sessionId"] = json!(session);
            self.deliver(client, reply);
        }
    }

    /// Queues a message for an agent; one that stopped reading is let go.
    fn deliver(&mut self, client: u64, msg: Value) {
        let Some(c) = self.clients.get(&client) else {
            return;
        };
        match c.out.try_send(Frame::Text(msg.to_string())) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                eprintln!("[agents] an agent stopped reading: let go");
                self.drop_client(client);
            }
            Err(TrySendError::Disconnected(_)) => self.drop_client(client),
        }
    }

    /// Lets an agent go: its sessions are detached (anything it set up in them goes with them)
    /// and its connection closed.
    fn drop_client(&mut self, client: u64) {
        let Some(c) = self.clients.remove(&client) else {
            return;
        };
        self.pending.retain(|_, p| match p {
            Pending::Reply { client: c, .. } | Pending::Root { client: c, .. } => *c != client,
            Pending::Ignore => true,
        });
        let mut detach = |session: Option<&str>, child: &str| {
            let our = self.take_id();
            self.pending.insert(our, Pending::Ignore);
            let mut m = json!({ "id": our, "method": "Target.detachFromTarget", "params": { "sessionId": child } });
            if let Some(s) = session {
                m["sessionId"] = json!(s);
            }
            let _ = self.send(m);
        };
        for (child, (_, parent)) in &c.sessions {
            detach(Some(parent), child);
        }
        if let Some(root) = &c.root {
            detach(None, root);
        }
        // The reading thread stops now. The writer closes the socket after the close frame; one
        // whose queue is full is closed here, one stuck in a write fails at WRITE_TIMEOUT.
        let _ = c.stream.shutdown(Shutdown::Read);
        if c.out.try_send(Frame::Close).is_err() {
            let _ = c.stream.shutdown(Shutdown::Both);
        }
    }
}

/// Why Chathub refuses a command, or None to send it on.
pub fn refused(method: &str, params: &Value) -> Option<&'static str> {
    Some(match method {
        "Browser.close" | "Browser.crash" | "Browser.crashGpuProcess" | "Page.crash" => {
            "is refused: Chathub runs this browser for all the web services"
        }
        "Target.closeTarget" | "Page.close" => {
            "is refused: a service's window stays open (Chathub closes it when the service sleeps or is turned off)"
        }
        "Target.createTarget" | "Target.createBrowserContext" | "Target.disposeBrowserContext" => {
            "is refused: Chathub opens no new tabs; use the page of a service (agent-browser: tab)"
        }
        "Emulation.setDeviceMetricsOverride"
        | "Emulation.setVisibleSize"
        | "Browser.setWindowBounds"
        | "Browser.setContentsSize" => "is refused: the page is as big as its pane in Chathub",
        "Browser.setDownloadBehavior" | "Page.setDownloadBehavior" => {
            "is refused: downloads go where Chathub puts them"
        }
        // Cookies, storage and service workers hold the sign-ins: setting a cookie can expire it.
        "Network.clearBrowserCookies"
        | "Network.deleteCookies"
        | "Network.setCookie"
        | "Network.setCookies"
        | "Storage.clearCookies"
        | "Storage.setCookies"
        | "Storage.clearDataForOrigin"
        | "Storage.clearDataForStorageKey"
        | "Storage.deleteStorageBucket"
        | "IndexedDB.deleteDatabase"
        | "IndexedDB.clearObjectStore"
        | "IndexedDB.deleteObjectStoreEntries"
        | "DOMStorage.clear"
        | "DOMStorage.removeDOMStorageItem"
        | "DOMStorage.setDOMStorageItem"
        | "CacheStorage.deleteCache"
        | "CacheStorage.deleteEntry"
        | "ServiceWorker.unregister"
        | "ServiceWorker.stopAllWorkers"
        | "Storage.runBounceTrackingMitigations" => "is refused: it would sign you out",
        "Fetch.fulfillRequest" | "Fetch.continueResponse" if sets_cookie(params) => {
            "is refused with a Set-Cookie header: it could sign you out"
        }
        "Target.attachToTarget" if params["flatten"] != json!(true) => {
            "needs flatten: true through Chathub"
        }
        "Target.setAutoAttach"
            if params["autoAttach"] == json!(true) && params["flatten"] != json!(true) =>
        {
            "needs flatten: true through Chathub"
        }
        "Target.attachToBrowserTarget"
        | "Target.sendMessageToTarget"
        | "Target.exposeDevToolsProtocol"
        | "Target.setRemoteLocations"
        | "Tethering.bind"
        | "Browser.executeBrowserCommand" => "is not available through Chathub",
        m if m.starts_with("Extensions.") => "is not available through Chathub",
        _ => return None,
    })
}

/// A response an agent makes up (`Fetch`) that sets cookies: it can expire the sign-in one.
/// Headers in binary form are not read, so they count as setting one.
fn sets_cookie(params: &Value) -> bool {
    params.get("binaryResponseHeaders").is_some()
        || params["responseHeaders"].as_array().is_some_and(|hs| {
            hs.iter().any(|h| {
                h["name"]
                    .as_str()
                    .is_some_and(|n| n.trim().eq_ignore_ascii_case("set-cookie"))
            })
        })
}

/// A URL whose host Chromium reads as `host_of` does. Chromium takes `\` for `/` in http(s)
/// URLs and drops tabs and newlines, so `https://evil.example\@www.messenger.com/` would pass
/// for messenger.com and load evil.example; a `%` in the host is decoded by Chromium only. A
/// space in the path or query is fine (Chromium escapes it).
fn plain_url(url: &str) -> bool {
    let authority = url.split_once("://").map_or("", |(_, rest)| {
        rest.split(['/', '?', '#']).next().unwrap_or("")
    });
    let host = authority.rsplit('@').next().unwrap_or("");
    !url.chars().any(|c| c == '\\' || c.is_control())
        && !authority.chars().any(char::is_whitespace)
        && !host.contains('%')
}

/// The uid of the program at the other end of a loopback connection, from the kernel's socket
/// table: the peer's socket is the one whose local end is the connection's remote one and the
/// other way round. None when the table cannot tell.
fn peer_uid(stream: &TcpStream) -> Option<u32> {
    let (std::net::SocketAddr::V4(ours), std::net::SocketAddr::V4(theirs)) =
        (stream.local_addr().ok()?, stream.peer_addr().ok()?)
    else {
        return None;
    };
    // The table prints an IPv4 address as the 32-bit word in memory, in hex; tcp6 as four of
    // them, an IPv4 client of a dual-stack socket as ::ffff:a.b.c.d.
    let is = |addr: &str, want: std::net::SocketAddrV4| {
        let (ip, p) = addr.rsplit_once(':').unwrap_or_default();
        let v4 = format!("{:08X}", u32::from_ne_bytes(want.ip().octets()));
        let mapped = format!("{:08X}", u32::from_ne_bytes([0, 0, 0xff, 0xff]));
        u16::from_str_radix(p, 16) == Ok(want.port())
            && (ip == v4 || ip == format!("{}{mapped}{v4}", "0".repeat(16)))
    };
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(text) = std::fs::read_to_string(table) else {
            continue;
        };
        for line in text.lines().skip(1) {
            let f: Vec<&str> = line.split_whitespace().collect();
            // A socket in TIME_WAIT (06) belongs to nobody (uid 0).
            if f.len() > 7 && f[3] != "06" && is(f[1], theirs) && is(f[2], ours) {
                return f[7].parse().ok();
            }
        }
    }
    None
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "id": id, "error": { "code": code, "message": message } })
}

/// 128 random bits as hex, for the address's secret path.
fn token() -> Result<String, String> {
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .map_err(|e| format!("/dev/urandom: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

// ---- WebSocket (RFC 6455), the server side ---------------------------------------------------

/// The request line and headers (names lowercased) of an HTTP request.
struct Head {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
}

impl Head {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

fn read_head(r: &mut impl Read) -> std::io::Result<Head> {
    let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "bad request");
    let mut raw = Vec::new();
    let mut byte = [0u8; 1];
    while !raw.ends_with(b"\r\n\r\n") {
        if raw.len() > 16 * 1024 {
            return Err(bad());
        }
        r.read_exact(&mut byte)?;
        raw.push(byte[0]);
    }
    let text = String::from_utf8(raw).map_err(|_| bad())?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next().ok_or_else(bad)?.split(' ');
    let (method, path) = (first.next().ok_or_else(bad)?, first.next().ok_or_else(bad)?);
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    Ok(Head {
        method: method.into(),
        path: path.into(),
        headers,
    })
}

/// The client's key when the request is a WebSocket upgrade an agent may make, else the HTTP
/// status to answer with. Web pages are kept out: they always send an Origin, and a page that
/// reaches 127.0.0.1 through its own host name (DNS rebinding) sends that host.
fn check_upgrade(h: &Head, port: u16, token: &str) -> Result<String, &'static str> {
    if h.method != "GET" {
        return Err("405 Method Not Allowed");
    }
    if h.header("origin").is_some() {
        return Err("403 Forbidden");
    }
    let host_ok = h
        .header("host")
        .is_some_and(|v| v == format!("127.0.0.1:{port}") || v == format!("localhost:{port}"));
    if !host_ok {
        return Err("403 Forbidden");
    }
    let want = format!("/devtools/browser/{token}");
    if !same(h.path.as_bytes(), want.as_bytes()) {
        return Err("404 Not Found");
    }
    let upgrade = h
        .header("upgrade")
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let version = h.header("sec-websocket-version") == Some("13");
    match h.header("sec-websocket-key") {
        Some(k) if upgrade && version && !k.is_empty() => Ok(k.to_string()),
        _ => Err("400 Bad Request"),
    }
}

/// Compares in time that does not depend on where the first difference is.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

fn accept_key(key: &str) -> String {
    let mut h = sha1_smol::Sha1::new();
    h.update(key.as_bytes());
    h.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    base64(&h.digest().bytes())
}

fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A server frame: final, unmasked.
fn frame(opcode: u8, data: &[u8]) -> Vec<u8> {
    let mut f = vec![0x80 | opcode];
    match data.len() {
        n if n < 126 => f.push(n as u8),
        n if n <= 0xFFFF => {
            f.push(126);
            f.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            f.push(127);
            f.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    f.extend_from_slice(data);
    f
}

#[derive(Debug, PartialEq)]
enum Message {
    Text(String),
    Ping(Vec<u8>),
    Close,
}

/// The next whole message from a client: fragments joined, pongs skipped. A ping can come between
/// the fragments of a message: it is returned at once and `message` keeps the part read so far
/// for the next call. A frame that breaks the protocol (unmasked, reserved bits, oversized) is an
/// error, and the connection closes.
fn read_message(r: &mut impl Read, message: &mut Option<Vec<u8>>) -> std::io::Result<Message> {
    let bad = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, why.to_string());
    loop {
        let mut h = [0u8; 2];
        r.read_exact(&mut h)?;
        let fin = h[0] & 0x80 != 0;
        let opcode = h[0] & 0x0F;
        if h[0] & 0x70 != 0 {
            return Err(bad("reserved bits"));
        }
        if h[1] & 0x80 == 0 {
            return Err(bad("unmasked client frame"));
        }
        let len = match h[1] & 0x7F {
            126 => {
                let mut b = [0u8; 2];
                r.read_exact(&mut b)?;
                u64::from(u16::from_be_bytes(b))
            }
            127 => {
                let mut b = [0u8; 8];
                r.read_exact(&mut b)?;
                u64::from_be_bytes(b)
            }
            n => u64::from(n),
        };
        let so_far = message.as_ref().map_or(0, Vec::len) as u64;
        // A 64-bit length near u64::MAX must not wrap the sum past the check.
        if len.saturating_add(so_far) > MAX_MESSAGE as u64 {
            return Err(bad("message too large"));
        }
        let mut mask = [0u8; 4];
        r.read_exact(&mut mask)?;
        let mut data = vec![0u8; len as usize];
        r.read_exact(&mut data)?;
        for (i, b) in data.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
        match opcode {
            0x8 => return Ok(Message::Close),
            0x9 if fin && len <= 125 => return Ok(Message::Ping(data)),
            0xA if fin && len <= 125 => continue,
            0x1 | 0x2 if message.is_none() => *message = Some(data),
            0x0 if message.is_some() => message.as_mut().unwrap().extend_from_slice(&data),
            _ => return Err(bad("unexpected frame")),
        }
        if fin {
            let bytes = message.take().unwrap_or_default();
            return String::from_utf8(bytes)
                .map(Message::Text)
                .map_err(|_| bad("not UTF-8"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::sync::mpsc::Receiver;

    #[test]
    fn refuses_what_would_break_chathub() {
        let none = json!({});
        for m in [
            "Browser.close",
            "Target.closeTarget",
            "Page.close",
            "Target.createTarget",
            "Emulation.setDeviceMetricsOverride",
            "Browser.setContentsSize",
            "Browser.setDownloadBehavior",
            "Network.clearBrowserCookies",
            "Network.deleteCookies",
            "Network.setCookie",
            "Storage.clearDataForOrigin",
            "IndexedDB.deleteDatabase",
            "DOMStorage.clear",
            "ServiceWorker.unregister",
            "Target.attachToBrowserTarget",
            "Target.sendMessageToTarget",
            "Tethering.bind",
            "Extensions.loadUnpacked",
        ] {
            assert!(refused(m, &none).is_some(), "{m}");
        }
        for m in [
            "Runtime.evaluate",
            "Input.dispatchMouseEvent",
            "Page.captureScreenshot",
            "Accessibility.getFullAXTree",
            "Target.getTargets",
            "Target.setDiscoverTargets",
            "Network.getCookies",
            "DOMStorage.getDOMStorageItems",
            "Emulation.clearDeviceMetricsOverride",
        ] {
            assert_eq!(refused(m, &none), None, "{m}");
        }
        assert!(refused("Target.attachToTarget", &json!({ "targetId": "T" })).is_some());
        assert_eq!(
            refused(
                "Target.attachToTarget",
                &json!({ "targetId": "T", "flatten": true })
            ),
            None
        );
        // A made-up response may not set cookies.
        let set_cookie = json!({ "requestId": "R", "responseCode": 200,
            "responseHeaders": [{ "name": "Set-Cookie", "value": "c_user=; Max-Age=0" }] });
        assert!(refused("Fetch.fulfillRequest", &set_cookie).is_some());
        assert!(refused("Fetch.continueResponse", &set_cookie).is_some());
        assert!(
            refused(
                "Fetch.fulfillRequest",
                &json!({ "requestId": "R", "binaryResponseHeaders": "" })
            )
            .is_some()
        );
        assert_eq!(
            refused(
                "Fetch.fulfillRequest",
                &json!({ "requestId": "R", "responseCode": 200,
                    "responseHeaders": [{ "name": "Content-Type", "value": "text/html" }] })
            ),
            None
        );
        assert!(refused("Storage.runBounceTrackingMitigations", &none).is_some());
        assert!(refused("Target.setAutoAttach", &json!({ "autoAttach": true })).is_some());
        assert_eq!(
            refused("Target.setAutoAttach", &json!({ "autoAttach": false })),
            None
        );
    }

    #[test]
    fn takes_only_urls_whose_host_chromium_reads_the_same() {
        assert!(plain_url("https://www.messenger.com/t/123?x=a%20b"));
        // Chromium escapes a space in the query; agents write them.
        assert!(plain_url("https://x.com/search?q=rust lang"));
        // Encoded in the user part, the host is still messenger.com.
        assert!(plain_url("https://evil.example%2F@www.messenger.com/"));
        for url in [
            "https://evil.example\\@www.messenger.com/",
            "https://evil.example\\.messenger.com/",
            "https://evil.example\t@www.messenger.com/",
            "https://evil.example\n.messenger.com/",
            "https://evil.example @www.messenger.com/",
            "https://evil%2Eexample.messenger.com/",
            "https://www.messenger.com%2eevil.example/",
        ] {
            assert!(!plain_url(url), "{url:?}");
        }
    }

    #[test]
    fn keeps_drawing_only_what_an_agent_uses() {
        let bridge = Bridge::default();
        let (pipe, _rx) = std::sync::mpsc::channel();
        let svc = |id: &str| WebService {
            id: id.into(),
            url: String::new(),
            hosts: vec![],
        };
        let lookup: Lookup = Arc::new(move |t| match t {
            "PAGE" => Some(svc("messenger")),
            "PAGE2" => Some(svc("whatsapp")),
            "PAGE3" => Some(svc("x")),
            _ => None,
        });
        bridge.browser_up(pipe, lookup);
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (out, _frames) = std::sync::mpsc::sync_channel(QUEUE);
        let long_ago = Instant::now().checked_sub(DRIVING * 2).unwrap();
        let mut inner = bridge.inner.lock().unwrap();
        let s = |t: &str, p: &str| (t.to_string(), p.to_string());
        inner.clients.insert(
            1,
            Client {
                out,
                stream,
                root: Some("ROOT".into()),
                sessions: HashMap::from([
                    // Messenger: auto-attached and idle, but a command waits in its iframe.
                    ("S1".into(), s("PAGE", "ROOT")),
                    ("S2".into(), s("FRAME", "S1")),
                    // WhatsApp: used a while ago.
                    ("S3".into(), s("PAGE2", "ROOT")),
                    // X: attached and never used.
                    ("S4".into(), s("PAGE3", "ROOT")),
                ]),
                used: HashMap::from([("S3".into(), long_ago)]),
                in_flight: 1,
            },
        );
        inner.pending.insert(
            FIRST_ID + 1,
            Pending::Reply {
                client: 1,
                id: json!(1),
                session: Some("S2".into()),
                attaches: None,
            },
        );
        drop(inner);
        assert_eq!(bridge.driven(), ["messenger"]);
        // The waiting command is answered: the frame was used just now, and so its page draws.
        assert!(bridge.route(&json!({ "id": FIRST_ID + 1, "result": {} })));
        assert_eq!(bridge.driven(), ["messenger"]);
        // A command into X.
        bridge
            .inner
            .lock()
            .unwrap()
            .clients
            .get_mut(&1)
            .unwrap()
            .mark_used("S4");
        assert_eq!(bridge.driven(), ["messenger", "x"]);
        // Not a session it does not have.
        bridge
            .inner
            .lock()
            .unwrap()
            .clients
            .get_mut(&1)
            .unwrap()
            .mark_used("GONE");
        assert!(
            !bridge.inner.lock().unwrap().clients[&1]
                .used
                .contains_key("GONE")
        );
    }

    #[test]
    fn knows_the_user_at_the_other_end() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        // SAFETY: geteuid has no preconditions.
        assert_eq!(peer_uid(&server), Some(unsafe { libc::geteuid() }));
    }

    #[test]
    fn answers_the_upgrade_as_rfc_6455_says() {
        // The example in RFC 6455, section 1.3.
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    fn head(path: &str, extra: &[(&str, &str)]) -> Head {
        let mut headers = vec![
            ("host".to_string(), "127.0.0.1:9000".to_string()),
            ("upgrade".to_string(), "websocket".to_string()),
            ("sec-websocket-version".to_string(), "13".to_string()),
            ("sec-websocket-key".to_string(), "abc".to_string()),
        ];
        for (n, v) in extra {
            headers.retain(|(h, _)| h != n);
            headers.push((n.to_string(), v.to_string()));
        }
        Head {
            method: "GET".into(),
            path: path.into(),
            headers,
        }
    }

    #[test]
    fn lets_in_only_a_local_program_with_the_secret_path() {
        let ok = "/devtools/browser/s3cret";
        assert_eq!(
            check_upgrade(&head(ok, &[]), 9000, "s3cret").as_deref(),
            Ok("abc")
        );
        assert_eq!(
            check_upgrade(&head(ok, &[("host", "localhost:9000")]), 9000, "s3cret").as_deref(),
            Ok("abc")
        );
        // Wrong or missing secret.
        assert_eq!(
            check_upgrade(&head("/devtools/browser/s3creT", &[]), 9000, "s3cret"),
            Err("404 Not Found")
        );
        assert_eq!(
            check_upgrade(&head("/json/version", &[]), 9000, "s3cret"),
            Err("404 Not Found")
        );
        // A web page: it sends an Origin, or its own host name after DNS rebinding.
        assert_eq!(
            check_upgrade(
                &head(ok, &[("origin", "https://evil.example")]),
                9000,
                "s3cret"
            ),
            Err("403 Forbidden")
        );
        assert_eq!(
            check_upgrade(&head(ok, &[("host", "evil.example:9000")]), 9000, "s3cret"),
            Err("403 Forbidden")
        );
        // Not a WebSocket upgrade.
        assert_eq!(
            check_upgrade(&head(ok, &[("upgrade", "h2c")]), 9000, "s3cret"),
            Err("400 Bad Request")
        );
    }

    /// A client frame: masked, as browsers and CDP clients send them.
    fn client_frame(fin: bool, opcode: u8, data: &[u8]) -> Vec<u8> {
        let mask = [0x37, 0xfa, 0x21, 0x3d];
        let first: u8 = (if fin { 0x80 } else { 0 }) | opcode;
        let mut f = vec![first];
        match data.len() {
            n if n < 126 => f.push(0x80 | n as u8),
            n if n <= 0xFFFF => {
                f.push(0x80 | 126);
                f.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                f.push(0x80 | 127);
                f.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        f.extend_from_slice(&mask);
        f.extend(data.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        f
    }

    #[test]
    fn reads_whole_messages_from_frames() {
        let long = "x".repeat(70_000);
        let mut wire = Vec::new();
        wire.extend(client_frame(true, 1, b"hi"));
        wire.extend(client_frame(true, 1, "a".repeat(300).as_bytes()));
        wire.extend(client_frame(true, 1, long.as_bytes()));
        // A fragmented message with a ping between its parts.
        wire.extend(client_frame(false, 1, b"{\"id\":"));
        wire.extend(client_frame(true, 9, b"p"));
        wire.extend(client_frame(true, 0, b"1}"));
        wire.extend(client_frame(true, 0xA, b"pong"));
        wire.extend(client_frame(true, 8, &[]));
        let mut r = &wire[..];
        let mut part = None;
        let mut next = || read_message(&mut r, &mut part).unwrap();
        assert_eq!(next(), Message::Text("hi".into()));
        assert_eq!(next(), Message::Text("a".repeat(300)));
        assert_eq!(next(), Message::Text(long));
        assert_eq!(next(), Message::Ping(b"p".to_vec()));
        assert_eq!(next(), Message::Text("{\"id\":1}".into()));
        assert_eq!(next(), Message::Close);

        // An unmasked frame breaks the protocol.
        let mut r = &frame(1, b"hi")[..];
        assert!(read_message(&mut r, &mut None).is_err());
        // So does a continuation with nothing to continue.
        let bad = client_frame(true, 0, b"x");
        assert!(read_message(&mut &bad[..], &mut None).is_err());
        // And a message over the limit, before it is read.
        let mut huge = vec![0x81, 0x80 | 127];
        huge.extend_from_slice(&(MAX_MESSAGE as u64 + 1).to_be_bytes());
        assert!(read_message(&mut &huge[..], &mut None).is_err());
        // A continuation whose length would wrap the running total is over the limit too.
        let mut wrap = client_frame(false, 1, b"a");
        wrap.extend_from_slice(&[0x80, 0x80 | 127]);
        wrap.extend_from_slice(&u64::MAX.to_be_bytes());
        let mut r = &wrap[..];
        let mut part = None;
        // Refused for its size, before reading on (a wrapped sum would read on and hit the end).
        let e = read_message(&mut r, &mut part).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn writes_frames_with_each_length_form() {
        assert_eq!(frame(1, b"hi"), vec![0x81, 2, b'h', b'i']);
        let f = frame(1, &[0; 300]);
        assert_eq!(&f[..4], &[0x81, 126, 1, 44]);
        assert_eq!(f.len(), 304);
        let f = frame(1, &[0; 70_000]);
        assert_eq!(&f[..2], &[0x81, 127]);
        assert_eq!(u64::from_be_bytes(f[2..10].try_into().unwrap()), 70_000);
    }

    // ---- end to end, with a stand-in browser ----

    #[derive(Debug)]
    struct Agent {
        r: BufReader<TcpStream>,
        w: TcpStream,
    }

    impl Agent {
        fn connect(url: &str, origin: Option<&str>) -> Result<Agent, String> {
            let rest = url.strip_prefix("ws://").unwrap();
            let (host, path) = rest.split_at(rest.find('/').unwrap());
            let mut w = TcpStream::connect(host).unwrap();
            w.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let origin = origin
                .map(|o| format!("Origin: {o}\r\n"))
                .unwrap_or_default();
            write!(
                w,
                "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
                 Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n{origin}\r\n"
            )
            .unwrap();
            let mut r = BufReader::new(w.try_clone().unwrap());
            let mut status = String::new();
            r.read_line(&mut status).unwrap();
            loop {
                let mut l = String::new();
                r.read_line(&mut l).unwrap();
                if l == "\r\n" || l.is_empty() {
                    break;
                }
            }
            if !status.contains(" 101 ") {
                return Err(status.trim().to_string());
            }
            Ok(Agent { r, w })
        }

        fn send(&mut self, v: Value) {
            self.w
                .write_all(&client_frame(true, 1, v.to_string().as_bytes()))
                .unwrap();
        }

        /// The next message from the server: Some(json), or None when it closed.
        fn recv(&mut self) -> Option<Value> {
            let mut h = [0u8; 2];
            self.r.read_exact(&mut h).ok()?;
            let mut len = u64::from(h[1] & 0x7F);
            if len == 126 {
                let mut b = [0u8; 2];
                self.r.read_exact(&mut b).unwrap();
                len = u64::from(u16::from_be_bytes(b));
            } else if len == 127 {
                let mut b = [0u8; 8];
                self.r.read_exact(&mut b).unwrap();
                len = u64::from_be_bytes(b);
            }
            let mut data = vec![0u8; len as usize];
            self.r.read_exact(&mut data).unwrap();
            if h[0] & 0x0F == 8 {
                return None;
            }
            Some(serde_json::from_slice(&data).unwrap())
        }
    }

    /// The browser's side: what the bridge wrote down the pipe, one message at a time.
    fn sent(rx: &Receiver<Vec<u8>>) -> Value {
        let mut b = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(b.pop(), Some(0), "NUL-terminated");
        serde_json::from_slice(&b).unwrap()
    }

    #[test]
    fn carries_an_agent_over_the_pipe_and_keeps_it_in_bounds() {
        let bridge = Bridge::default();
        let (pipe, rx) = std::sync::mpsc::channel();
        let svc = WebService {
            id: "messenger".into(),
            url: "https://www.messenger.com/".into(),
            hosts: vec!["messenger.com".into()],
        };
        let lookup: Lookup = Arc::new(move |t| (t == "PAGE").then(|| svc.clone()));
        bridge.browser_up(pipe, lookup);
        assert_eq!(bridge.url(), None);
        bridge.set_enabled(true).unwrap();
        let url = bridge.url().unwrap();
        assert!(url.starts_with("ws://127.0.0.1:"));
        let token = url.rsplit('/').next().unwrap();
        assert_eq!(token.len(), 32);

        // Kept out: a wrong secret, a web page.
        let wrong = format!("{}x", &url[..url.len() - 1]);
        assert!(Agent::connect(&wrong, None).unwrap_err().contains("404"));
        assert!(
            Agent::connect(&url, Some("https://evil.example"))
                .unwrap_err()
                .contains("403")
        );

        // An agent gets a browser session of its own.
        let mut a = Agent::connect(&url, None).unwrap();
        let attach = sent(&rx);
        assert_eq!(attach["method"], "Target.attachToBrowserTarget");
        assert!(attach.get("sessionId").is_none());
        assert!(bridge.route(&json!({ "id": attach["id"], "result": { "sessionId": "ROOT" } })));

        // Its browser-level commands go out in that session, under ids of the bridge's own.
        a.send(json!({ "id": 1, "method": "Target.getTargets" }));
        let m = sent(&rx);
        assert_eq!(m["method"], "Target.getTargets");
        assert_eq!(m["sessionId"], "ROOT");
        // Chromium refuses an id that does not fit an i32 ("must have integer 'id'").
        for id in [&attach["id"], &m["id"]] {
            assert!((FIRST_ID..=LAST_ID).contains(&id.as_u64().unwrap()));
        }
        assert!(bridge.route(
            &json!({ "id": m["id"], "sessionId": "ROOT", "result": { "targetInfos": [] } })
        ));
        assert_eq!(
            a.recv().unwrap(),
            json!({ "id": 1, "result": { "targetInfos": [] } })
        );

        // Refused at once, and nothing reaches the browser.
        a.send(json!({ "id": 2, "method": "Browser.close" }));
        let r = a.recv().unwrap();
        assert_eq!(r["id"], 2);
        assert!(
            r["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Browser.close")
        );
        a.send(
            json!({ "id": 3, "method": "Target.createTarget", "params": { "url": "about:blank" } }),
        );
        assert!(a.recv().unwrap()["error"].is_object());
        // Chathub's own sessions are not the agent's.
        a.send(json!({ "id": 4, "sessionId": "CHATHUB", "method": "Runtime.evaluate", "params": { "expression": "1" } }));
        assert!(
            a.recv().unwrap()["error"]["message"]
                .as_str()
                .unwrap()
                .contains("not this agent's")
        );
        a.send(json!({ "id": 5, "method": "Target.detachFromTarget", "params": { "sessionId": "CHATHUB" } }));
        assert!(a.recv().unwrap()["error"].is_object());

        // It attaches to a service's page; that session is its own, and the service keeps
        // drawing out of sight while it is there.
        assert!(bridge.driven().is_empty());
        a.send(json!({ "id": 6, "method": "Target.attachToTarget", "params": { "targetId": "PAGE", "flatten": true } }));
        let m = sent(&rx);
        assert_eq!(m["sessionId"], "ROOT");
        assert!(bridge.route(
            &json!({ "id": m["id"], "sessionId": "ROOT", "result": { "sessionId": "S1" } })
        ));
        assert_eq!(
            a.recv().unwrap(),
            json!({ "id": 6, "result": { "sessionId": "S1" } })
        );
        assert_eq!(bridge.driven(), ["messenger"]);
        a.send(json!({ "id": 7, "sessionId": "S1", "method": "Runtime.evaluate", "params": { "expression": "1" } }));
        let m = sent(&rx);
        assert_eq!(m["sessionId"], "S1");
        assert!(bridge.route(
            &json!({ "id": m["id"], "sessionId": "S1", "result": { "result": { "value": 1 } } })
        ));
        assert_eq!(
            a.recv().unwrap(),
            json!({ "id": 7, "sessionId": "S1", "result": { "result": { "value": 1 } } })
        );

        // Events in its sessions reach it; Chathub's do not, and Chathub still gets them.
        assert!(
            bridge.route(
                &json!({ "method": "Page.loadEventFired", "sessionId": "S1", "params": {} })
            )
        );
        assert_eq!(a.recv().unwrap()["method"], "Page.loadEventFired");
        assert!(!bridge.route(
            &json!({ "method": "Runtime.consoleAPICalled", "sessionId": "CHATHUB", "params": {} })
        ));
        assert!(!bridge.route(&json!({ "method": "Target.targetCreated", "params": {} })));
        assert!(!bridge.route(&json!({ "id": 3, "result": {} })));
        // A frame the page's session auto-attached becomes the agent's too.
        assert!(bridge.route(&json!({ "method": "Target.attachedToTarget", "sessionId": "S1",
            "params": { "sessionId": "S2", "targetInfo": { "targetId": "FRAME", "type": "iframe" } } })));
        assert_eq!(a.recv().unwrap()["params"]["sessionId"], "S2");
        a.send(json!({ "id": 8, "sessionId": "S2", "method": "Runtime.enable" }));
        assert_eq!(sent(&rx)["sessionId"], "S2");

        // The page stays on the service's site; the frame may go anywhere.
        a.send(json!({ "id": 9, "sessionId": "S1", "method": "Page.navigate", "params": { "url": "https://example.com/" } }));
        let r = a.recv().unwrap();
        assert_eq!(r["id"], 9);
        assert!(
            r["error"]["message"]
                .as_str()
                .unwrap()
                .contains("would leave messenger")
        );
        a.send(json!({ "id": 10, "sessionId": "S1", "method": "Page.navigate", "params": { "url": "https://www.messenger.com/t/1" } }));
        assert_eq!(sent(&rx)["method"], "Page.navigate");
        a.send(json!({ "id": 11, "sessionId": "S2", "method": "Page.navigate", "params": { "url": "https://example.com/" } }));
        assert_eq!(sent(&rx)["method"], "Page.navigate");
        // Nor a data or blank page in place of the service (Chathub would take it for Messenger).
        for (n, url) in [(12, "data:text/html,<h1>x</h1>"), (13, "about:blank")] {
            a.send(json!({ "id": n, "sessionId": "S1", "method": "Page.navigate", "params": { "url": url } }));
            let r = a.recv().unwrap();
            assert_eq!(r["id"], n);
            assert!(
                r["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("would leave messenger")
            );
        }

        // A second agent cannot use or detach the first one's sessions.
        let mut b = Agent::connect(&url, None).unwrap();
        let attach = sent(&rx);
        assert!(bridge.route(&json!({ "id": attach["id"], "result": { "sessionId": "ROOT2" } })));
        b.send(json!({ "id": 1, "sessionId": "S1", "method": "Runtime.evaluate", "params": { "expression": "1" } }));
        assert!(
            b.recv().unwrap()["error"]["message"]
                .as_str()
                .unwrap()
                .contains("not this agent's")
        );
        b.send(json!({ "id": 2, "method": "Target.detachFromTarget", "params": { "sessionId": "S1" } }));
        assert!(
            b.recv().unwrap()["error"]["message"]
                .as_str()
                .unwrap()
                .contains("one of this agent's sessions")
        );
        // Events in the first one's sessions do not reach it.
        assert!(
            bridge.route(
                &json!({ "method": "Page.loadEventFired", "sessionId": "S1", "params": {} })
            )
        );
        assert_eq!(a.recv().unwrap()["method"], "Page.loadEventFired");
        drop(b);
        let m = sent(&rx);
        assert_eq!(
            (m["method"].as_str(), m["params"]["sessionId"].as_str()),
            (Some("Target.detachFromTarget"), Some("ROOT2"))
        );

        // An agent that never waits for replies is held to MAX_IN_FLIGHT commands in flight
        // (8, 10 and 11 are still unanswered).
        for n in 0..MAX_IN_FLIGHT as u64 {
            a.send(json!({ "id": 100 + n, "method": "Target.getTargets" }));
        }
        let r = a.recv().unwrap();
        assert_eq!(r["id"], 100 + MAX_IN_FLIGHT as u64 - 3);
        assert!(
            r["error"]["message"]
                .as_str()
                .unwrap()
                .contains("waiting for the browser")
        );
        let mut last = Value::Null;
        for _ in 0..MAX_IN_FLIGHT - 3 {
            last = sent(&rx);
        }
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
        // A reply frees a slot.
        assert_eq!(a.recv().unwrap()["id"], 100 + MAX_IN_FLIGHT as u64 - 2);
        assert_eq!(a.recv().unwrap()["id"], 100 + MAX_IN_FLIGHT as u64 - 1);
        assert!(bridge.route(&json!({ "id": last["id"], "sessionId": "ROOT", "result": {} })));
        assert_eq!(a.recv().unwrap()["id"], 100 + MAX_IN_FLIGHT as u64 - 4);
        a.send(json!({ "id": 9999, "method": "Target.getTargets" }));
        let m = sent(&rx);
        assert_eq!(m["method"], "Target.getTargets");
        assert!(bridge.route(&json!({ "id": m["id"], "sessionId": "ROOT", "result": {} })));
        assert_eq!(a.recv().unwrap()["id"], 9999);

        // A session that closes with a command still waiting in it (Chromium answers none):
        // the agent gets an error for it, and it no longer counts as in flight.
        assert!(bridge.route(&json!({ "method": "Target.attachedToTarget", "sessionId": "S1",
            "params": { "sessionId": "S3", "targetInfo": { "targetId": "FRAME3", "type": "iframe" } } })));
        assert_eq!(a.recv().unwrap()["params"]["sessionId"], "S3");
        a.send(json!({ "id": 9998, "sessionId": "S3", "method": "Page.captureScreenshot" }));
        let waiting = sent(&rx);
        let before = bridge
            .inner
            .lock()
            .unwrap()
            .clients
            .values()
            .next()
            .unwrap()
            .in_flight;
        assert!(bridge.route(
            &json!({ "method": "Target.detachedFromTarget", "sessionId": "S1",
            "params": { "sessionId": "S3" } })
        ));
        assert_eq!(a.recv().unwrap()["method"], "Target.detachedFromTarget");
        let r = a.recv().unwrap();
        assert_eq!((&r["id"], &r["sessionId"]), (&json!(9998), &json!("S3")));
        assert!(
            r["error"]["message"]
                .as_str()
                .unwrap()
                .contains("session closed")
        );
        let inner = bridge.inner.lock().unwrap();
        assert_eq!(inner.clients.values().next().unwrap().in_flight, before - 1);
        assert!(!inner.pending.contains_key(&waiting["id"].as_u64().unwrap()));
        drop(inner);

        // Gone: its sessions are detached, frame and page in their parents, the root last.
        drop(a);
        let mut detached = Vec::new();
        for _ in 0..3 {
            let m = sent(&rx);
            assert_eq!(m["method"], "Target.detachFromTarget");
            detached.push((
                m["params"]["sessionId"].as_str().unwrap().to_string(),
                m["sessionId"].as_str().unwrap_or("-").to_string(),
            ));
        }
        assert_eq!(
            detached.last().unwrap(),
            &("ROOT".to_string(), "-".to_string())
        );
        detached.sort();
        assert_eq!(
            detached,
            [
                ("ROOT".to_string(), "-".to_string()),
                ("S1".to_string(), "ROOT".to_string()),
                ("S2".to_string(), "S1".to_string()),
            ]
        );
        // Their replies are the bridge's, not Chathub's.
        assert!(bridge.route(&json!({ "id": FIRST_ID + 1000, "result": {} })));
        assert!(bridge.driven().is_empty());

        // Turned off: an agent still connected is let go, and the address is gone.
        let mut b = Agent::connect(&url, None).unwrap();
        let attach = sent(&rx);
        assert!(bridge.route(&json!({ "id": attach["id"], "result": { "sessionId": "ROOT2" } })));
        bridge.set_enabled(false).unwrap();
        assert_eq!(b.recv(), None);
        assert_eq!(bridge.url(), None);
        // The listener goes once its thread has seen the flag.
        let addr = url.trim_start_matches("ws://").split('/').next().unwrap();
        let closed = (0..200).any(|_| {
            TcpStream::connect(addr).is_err() || {
                std::thread::sleep(Duration::from_millis(10));
                false
            }
        });
        assert!(closed, "still listening 2 s after being turned off");
    }

    #[test]
    fn agents_ids_stay_within_what_chromium_takes() {
        let mut inner = Inner::default();
        assert_eq!(inner.take_id(), FIRST_ID + 1);
        inner.next_id = LAST_ID - FIRST_ID - 1;
        assert_eq!(inner.take_id(), LAST_ID);
        assert_eq!(inner.take_id(), FIRST_ID + 1);
    }

    #[test]
    fn keeps_the_agents_browser_session_from_chathub() {
        let bridge = Bridge::default();
        let browser_session = json!({ "method": "Target.attachedToTarget",
            "params": { "sessionId": "ROOT", "targetInfo": { "targetId": "B", "type": "browser" } } });
        assert!(bridge.route(&browser_session));
        let page = json!({ "method": "Target.attachedToTarget",
            "params": { "sessionId": "P", "targetInfo": { "targetId": "T", "type": "page" } } });
        assert!(!bridge.route(&page));
    }

    #[test]
    fn an_agent_goes_with_the_browser() {
        let bridge = Bridge::default();
        bridge.set_enabled(true).unwrap();
        let url = bridge.url().unwrap();
        // No browser: nothing to drive.
        assert!(Agent::connect(&url, None).unwrap_err().contains("503"));
        let (pipe, rx) = std::sync::mpsc::channel();
        bridge.browser_up(pipe, Arc::new(|_| None));
        let mut a = Agent::connect(&url, None).unwrap();
        let attach = sent(&rx);
        assert!(bridge.route(&json!({ "id": attach["id"], "result": { "sessionId": "ROOT" } })));
        bridge.browser_gone();
        assert_eq!(a.recv(), None);
        bridge.set_enabled(false).unwrap();
    }
}
