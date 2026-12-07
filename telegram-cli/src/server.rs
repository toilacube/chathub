//! The one process that holds TDLib (its database takes one process at a time). Commands reach
//! it over a unix socket, a JSON request per connection; `watch` keeps its connection and gets
//! each new message on it.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use crate::msg;
use crate::td::Td;

/// How long a TDLib request may take. A `read` or `send` makes two or three, and Chathub gives
/// the whole command 75 s.
const CALL: Duration = Duration::from_secs(20);
/// How long a server with no client stays up.
const IDLE: Duration = Duration::from_secs(600);

/// TDLib's start-up settings: the app's id from my.telegram.org and where the session lives.
pub struct Params {
    pub api_id: i64,
    pub api_hash: String,
    pub data_dir: std::path::PathBuf,
}

#[derive(Default)]
struct St {
    /// authorizationState's type, without the prefix: "Ready", "WaitPhoneNumber", ...
    auth: String,
    waiting: HashMap<u64, Sender<Value>>,
    chats: HashMap<i64, Value>,
    users: HashMap<i64, Value>,
    watchers: Vec<Sender<Value>>,
    /// Sends that ended, by the id the message had while it went, and when. One nobody waits
    /// for any more (the send gave up) is dropped after a while.
    sent: HashMap<i64, (Instant, Result<Value, String>)>,
    me: Option<i64>,
}

pub struct Server {
    td: Box<dyn Td>,
    params: Params,
    st: Mutex<St>,
    changed: Condvar,
    next: AtomicU64,
    clients: AtomicUsize,
    last_seen: Mutex<Instant>,
}

impl Server {
    pub fn new(td: Box<dyn Td>, params: Params) -> Arc<Server> {
        Arc::new(Server {
            td,
            params,
            st: Mutex::default(),
            changed: Condvar::new(),
            next: AtomicU64::new(1),
            clients: AtomicUsize::new(0),
            last_seen: Mutex::new(Instant::now()),
        })
    }

    /// Takes in what TDLib says, on the one thread that receives. It never waits on TDLib:
    /// anything that needs another request is done by the client's thread.
    pub fn pump(&self, ev: Value) {
        let mut st = self.st.lock().unwrap();
        if let Some(tx) = ev["@extra"].as_u64().and_then(|x| st.waiting.remove(&x)) {
            let _ = tx.send(ev);
            return;
        }
        match ev["@type"].as_str().unwrap_or("") {
            "updateAuthorizationState" => {
                let t = ev["authorization_state"]["@type"].as_str().unwrap_or("");
                st.auth = t.trim_start_matches("authorizationState").to_string();
                if st.auth == "WaitTdlibParameters" {
                    self.td.send(&self.tdlib_parameters());
                }
            }
            "updateNewChat" => {
                if let Some(id) = ev["chat"]["id"].as_i64() {
                    st.chats.insert(id, ev["chat"].clone());
                }
            }
            "updateChatTitle" => {
                if let Some(c) = ev["chat_id"].as_i64().and_then(|id| st.chats.get_mut(&id)) {
                    c["title"] = ev["title"].clone();
                }
            }
            "updateUser" => {
                if let Some(id) = ev["user"]["id"].as_i64() {
                    st.users.insert(id, ev["user"].clone());
                }
            }
            // One being sent comes again, with its own id, when it went.
            "updateNewMessage" if ev["message"]["sending_state"].is_null() => {
                st.watchers
                    .retain(|w| w.send(ev["message"].clone()).is_ok());
            }
            "updateMessageSendSucceeded" => {
                let m = ev["message"].clone();
                st.watchers.retain(|w| w.send(m.clone()).is_ok());
                if let Some(old) = ev["old_message_id"].as_i64() {
                    st.sent.retain(|_, (at, _)| at.elapsed() < 2 * CALL);
                    st.sent.insert(old, (Instant::now(), Ok(m)));
                }
            }
            "updateMessageSendFailed" => {
                if let Some(old) = ev["old_message_id"].as_i64() {
                    let why = ev["error"]["message"].as_str().unwrap_or("failed");
                    st.sent.retain(|_, (at, _)| at.elapsed() < 2 * CALL);
                    st.sent.insert(old, (Instant::now(), Err(why.to_string())));
                }
            }
            _ => return,
        }
        self.changed.notify_all();
    }

    fn tdlib_parameters(&self) -> Value {
        let p = &self.params;
        json!({
            "@type": "setTdlibParameters",
            "use_test_dc": false,
            "database_directory": p.data_dir.join("db"),
            "files_directory": p.data_dir.join("files"),
            "database_encryption_key": "",
            "use_file_database": false,
            "use_chat_info_database": true,
            "use_message_database": true,
            "use_secret_chats": false,
            "api_id": p.api_id,
            "api_hash": p.api_hash,
            "system_language_code": "en",
            "device_model": "telegram-cli",
            "system_version": "Linux",
            "application_version": env!("CARGO_PKG_VERSION"),
        })
    }

    /// A TDLib request and its answer; TDLib's error as the error.
    pub fn call(&self, mut req: Value) -> Result<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel();
        self.st.lock().unwrap().waiting.insert(id, tx);
        req["@extra"] = json!(id);
        self.td.send(&req);
        let got = rx.recv_timeout(CALL);
        self.st.lock().unwrap().waiting.remove(&id);
        let v = got.map_err(|_| anyhow!("Telegram did not answer {}", req["@type"]))?;
        if v["@type"] == "error" {
            bail!("{}", v["message"].as_str().unwrap_or("error"));
        }
        Ok(v)
    }

    /// Waits for TDLib to know where the login stands (it starts on its first request).
    fn auth(&self) -> String {
        let deadline = Instant::now() + CALL;
        let mut st = self.st.lock().unwrap();
        while st.auth.is_empty() || st.auth == "WaitTdlibParameters" {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            st = self.changed.wait_timeout(st, left).unwrap().0;
        }
        st.auth.clone()
    }

    fn ready(&self) -> Result<()> {
        match self.auth().as_str() {
            "Ready" => Ok(()),
            "" | "WaitTdlibParameters" => bail!("TDLib did not start"),
            "Closing" | "Closed" | "LoggingOut" => bail!("telegram-cli is stopping"),
            _ => bail!("not signed in to Telegram: telegram-cli login"),
        }
    }

    fn me(&self) -> Result<i64> {
        if let Some(me) = self.st.lock().unwrap().me {
            return Ok(me);
        }
        let u = self.call(json!({"@type": "getMe"}))?;
        let id = u["id"].as_i64().ok_or_else(|| anyhow!("getMe: no id"))?;
        let mut st = self.st.lock().unwrap();
        st.me = Some(id);
        st.users.insert(id, u);
        Ok(id)
    }

    fn chat(&self, id: i64) -> Result<Value> {
        if let Some(c) = self.st.lock().unwrap().chats.get(&id) {
            return Ok(c.clone());
        }
        let c = self.call(json!({"@type": "getChat", "chat_id": id}))?;
        self.st.lock().unwrap().chats.insert(id, c.clone());
        Ok(c)
    }

    fn chat_ref(&self, id: i64) -> Result<Value> {
        let me = self.me().ok();
        Ok(msg::chat_ref(&self.chat(id)?, me))
    }

    /// The name of who sent a message: a user, or a chat posting as itself.
    fn sender_name(&self, m: &Value) -> String {
        match msg::sender(m) {
            Some((true, id)) => {
                let cached = self.st.lock().unwrap().users.get(&id).cloned();
                cached
                    .or_else(|| self.call(json!({"@type": "getUser", "user_id": id})).ok())
                    .map(|u| msg::user_name(&u))
                    .unwrap_or_else(|| format!("user {id}"))
            }
            Some((false, id)) => self
                .chat(id)
                .map(|c| c["title"].as_str().unwrap_or("").to_string())
                .unwrap_or_default(),
            None => String::new(),
        }
    }

    /// A chat by what the user typed: "me" (Saved Messages), its id, @username, or its name
    /// (whole, else a unique part of it, any case).
    pub fn resolve(&self, chat: &str) -> Result<i64> {
        let chat = chat.trim();
        if chat == "me" {
            let me = self.me()?;
            let c =
                self.call(json!({"@type": "createPrivateChat", "user_id": me, "force": false}))?;
            return c["id"].as_i64().ok_or_else(|| anyhow!("no Saved Messages"));
        }
        if let Ok(id) = chat.parse::<i64>() {
            self.chat(id)?;
            return Ok(id);
        }
        if let Some(name) = chat.strip_prefix('@') {
            let c = self.call(json!({"@type": "searchPublicChat", "username": name}))?;
            return c["id"].as_i64().ok_or_else(|| anyhow!("no chat @{name}"));
        }
        // Every chat of the main list, then a match on the names.
        // 404: all of them are here. Twice no new chat (their updates can come after the
        // answer): nothing more is coming either.
        let mut still = 0;
        for _ in 0..50 {
            let before = self.st.lock().unwrap().chats.len();
            let more = self.call(
                json!({"@type": "loadChats", "chat_list": {"@type": "chatListMain"},
                                 "limit": 100}),
            );
            if more.is_err() {
                break;
            }
            if self.st.lock().unwrap().chats.len() == before {
                still += 1;
                if still == 2 {
                    break;
                }
            } else {
                still = 0;
            }
        }
        let want = chat.to_lowercase();
        let st = self.st.lock().unwrap();
        let named: Vec<(i64, String)> = st
            .chats
            .values()
            .filter_map(|c| Some((c["id"].as_i64()?, c["title"].as_str()?.to_string())))
            .collect();
        drop(st);
        let exact: Vec<_> = named
            .iter()
            .filter(|(_, t)| t.to_lowercase() == want)
            .collect();
        let found: Vec<_> = if exact.is_empty() {
            named
                .iter()
                .filter(|(_, t)| t.to_lowercase().contains(&want))
                .collect()
        } else {
            exact
        };
        match found.as_slice() {
            [(id, _)] => Ok(*id),
            [] => bail!("no chat named {chat:?}"),
            many => bail!(
                "{} chats match {chat:?}: {}; use the id",
                many.len(),
                many.iter()
                    .take(6)
                    .map(|(id, t)| format!("{t} ({id})"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    /// The last `n` messages of a chat, oldest first, and whether there are older ones.
    pub fn history(&self, chat: i64, n: usize) -> Result<(Vec<Value>, bool)> {
        let mut got: Vec<Value> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut from = 0i64;
        // TDLib answers the first asks from what it has here, often only a message or two.
        // A page with nothing new (empty, or only `from` itself again) counts as empty.
        // TDLib 1.8.71 starts a page below `from` (tried on a real chat); were a build to start
        // it at `from`, the dedup and the one extra asked for keep the read whole and finite.
        let mut empty = 0;
        while got.len() < n && empty < 2 {
            // One more than wanted after the first page, for `from` if it comes again.
            let want = n - got.len() + usize::from(from != 0);
            let v = self.call(json!({"@type": "getChatHistory", "chat_id": chat,
                "from_message_id": from, "offset": 0,
                "limit": want.min(100), "only_local": false}))?;
            let page = v["messages"].as_array().cloned().unwrap_or_default();
            let new: Vec<Value> = page
                .into_iter()
                .filter(|m| m["id"].as_i64().is_some_and(|id| seen.insert(id)))
                .collect();
            match new.last().and_then(|m| m["id"].as_i64()) {
                Some(last) => {
                    from = last;
                    got.extend(new);
                    empty = 0;
                }
                None => empty += 1,
            }
        }
        let more = got.len() >= n;
        got.truncate(n);
        got.reverse();
        Ok((got, more))
    }

    /// Sends a text and waits for Telegram to take it: the message as it is then.
    pub fn send(&self, chat: i64, text: &str) -> Result<Value> {
        let m = self.call(json!({"@type": "sendMessage", "chat_id": chat,
            "input_message_content": {"@type": "inputMessageText",
                "text": {"@type": "formattedText", "text": text}}}))?;
        let id = m["id"]
            .as_i64()
            .ok_or_else(|| anyhow!("sendMessage: no id"))?;
        if m["sending_state"].is_null() {
            return Ok(m);
        }
        let deadline = Instant::now() + CALL;
        let mut st = self.st.lock().unwrap();
        loop {
            if let Some((_, done)) = st.sent.remove(&id) {
                return done.map_err(|e| anyhow!(e));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                bail!("Telegram has not confirmed it yet; look in the chat before sending again");
            }
            st = self.changed.wait_timeout(st, left).unwrap().0;
        }
    }

    /// A message as printed, with its sender's name.
    pub fn print(&self, m: &Value) -> Value {
        msg::message(m, &self.sender_name(m))
    }

    /// Gives the step the login waits for, then waits for the next state.
    fn login(&self, req: &Value) -> Result<Value> {
        let state = self.auth();
        let given = |k: &str| req[k].as_str().filter(|s| !s.is_empty());
        let step = match state.as_str() {
            "Ready" => None,
            "WaitPhoneNumber" => given("phone")
                .map(|p| json!({"@type": "setAuthenticationPhoneNumber", "phone_number": p})),
            "WaitCode" => {
                given("code").map(|c| json!({"@type": "checkAuthenticationCode", "code": c}))
            }
            "WaitPassword" => given("password")
                .map(|p| json!({"@type": "checkAuthenticationPassword", "password": p})),
            "" | "WaitTdlibParameters" => bail!("TDLib did not start"),
            other => bail!("Telegram asks for {other}, which telegram-cli cannot answer"),
        };
        if let Some(step) = step {
            self.call(step)?;
            let deadline = Instant::now() + CALL;
            let mut st = self.st.lock().unwrap();
            while st.auth == state && Instant::now() < deadline {
                st = self
                    .changed
                    .wait_timeout(st, Duration::from_secs(1))
                    .unwrap()
                    .0;
            }
        }
        self.status()
    }

    fn status(&self) -> Result<Value> {
        let state = self.auth();
        let mut v = json!({"state": state});
        if state == "Ready" {
            let me = self.me()?;
            let u = self
                .st
                .lock()
                .unwrap()
                .users
                .get(&me)
                .cloned()
                .unwrap_or_default();
            v["me"] = json!({"id": me.to_string(), "name": msg::user_name(&u),
                "username": u["usernames"]["active_usernames"][0]});
        }
        Ok(v)
    }

    fn chats(&self, n: usize) -> Result<Value> {
        self.ready()?;
        let v = self.call(
            json!({"@type": "getChats", "chat_list": {"@type": "chatListMain"},
            "limit": n}),
        )?;
        let me = self.me().ok();
        let mut out = Vec::new();
        for id in v["chat_ids"].as_array().cloned().unwrap_or_default() {
            let Some(id) = id.as_i64() else { continue };
            let c = self.chat(id)?;
            let mut r = msg::chat_ref(&c, me);
            r["unread"] = c["unread_count"].clone();
            out.push(r);
        }
        Ok(json!({"chats": out}))
    }

    /// One request: its answer, or for `watch` every new message until the client goes.
    pub fn handle(&self, req: &Value, out: &mut dyn Write) -> Result<()> {
        let n = req["n"].as_u64().unwrap_or(20).clamp(1, 1000) as usize;
        let chat = req["chat"].as_str().unwrap_or("");
        let answer = match req["cmd"].as_str().unwrap_or("") {
            "status" => self.status()?,
            "login" => self.login(req)?,
            "chats" => self.chats(n)?,
            "read" => {
                self.ready()?;
                let id = self.resolve(chat)?;
                let (messages, more) = self.history(id, n)?;
                let messages: Vec<Value> = messages.iter().map(|m| self.print(m)).collect();
                json!({"chat": self.chat_ref(id)?, "messages": messages, "hasMore": more})
            }
            "send" => {
                self.ready()?;
                let id = self.resolve(chat)?;
                let text = req["text"].as_str().unwrap_or("");
                if text.trim().is_empty() {
                    bail!("nothing to send");
                }
                let m = self.send(id, text)?;
                json!({"chat": self.chat_ref(id)?, "message": self.print(&m)})
            }
            "watch" => return self.watch(out),
            "stop" => {
                writeln!(out, "{}", json!({"ok": true}))?;
                self.stop();
            }
            other => bail!("unknown request {other:?}"),
        };
        writeln!(out, "{}", json!({"ok": true, "result": answer}))?;
        Ok(())
    }

    fn watch(&self, out: &mut dyn Write) -> Result<()> {
        self.ready()?;
        let me = self.me().ok();
        let (tx, rx): (Sender<Value>, Receiver<Value>) = channel();
        self.st.lock().unwrap().watchers.push(tx);
        writeln!(out, "{}", json!({"ok": true}))?;
        out.flush()?;
        loop {
            match rx.recv_timeout(Duration::from_secs(30)) {
                Ok(m) => {
                    let Some(chat) = m["chat_id"].as_i64() else {
                        continue;
                    };
                    let mut v = self.print(&m);
                    v["chat"] = self
                        .chat(chat)
                        .map(|c| msg::chat_ref(&c, me))
                        .unwrap_or_else(
                            |_| json!({"id": chat.to_string(), "name": "", "kind": ""}),
                        );
                    writeln!(out, "{v}")?;
                }
                // A blank line now and then: a client that went is noticed and let go.
                Err(_) => writeln!(out)?,
            }
            out.flush()?;
        }
    }

    /// Closes TDLib (it saves its state) and ends the process.
    pub fn stop(&self) -> ! {
        let _ = self.call(json!({"@type": "close"}));
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut st = self.st.lock().unwrap();
        while st.auth != "Closed" && Instant::now() < deadline {
            st = self
                .changed
                .wait_timeout(st, Duration::from_millis(200))
                .unwrap()
                .0;
        }
        let _ = std::fs::remove_file(crate::paths::socket());
        std::process::exit(0)
    }

    /// One client, counted in `clients` by the accept loop before this runs, so the idle check
    /// never sees a client that came in as nobody.
    fn serve_one(self: &Arc<Self>, stream: UnixStream) {
        let mut out = stream.try_clone().ok();
        let mut line = String::new();
        let read = BufReader::new(stream).read_line(&mut line);
        if let (Ok(_), Some(out)) = (read, out.as_mut()) {
            let req: Value = serde_json::from_str(&line).unwrap_or_default();
            if let Err(e) = self.handle(&req, out) {
                let _ = writeln!(out, "{}", json!({"error": format!("{e:#}")}));
            }
        }
        *self.last_seen.lock().unwrap() = Instant::now();
        self.clients.fetch_sub(1, Ordering::SeqCst);
    }

    /// Runs the server on `listener` until `stop`, or until it has had no client for `IDLE`.
    pub fn run(self: Arc<Self>, listener: UnixListener) -> ! {
        let me = self.clone();
        std::thread::spawn(move || {
            loop {
                if let Some(ev) = me.td.receive(1.0) {
                    me.pump(ev);
                }
            }
        });
        // TDLib starts on its first request, and then asks for its parameters.
        self.td
            .send(&json!({"@type": "getOption", "name": "version"}));
        let me = self.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(15));
                let idle = me.last_seen.lock().unwrap().elapsed();
                if me.clients.load(Ordering::SeqCst) == 0 && idle > IDLE {
                    me.stop();
                }
            }
        });
        for stream in listener.incoming().flatten() {
            self.clients.fetch_add(1, Ordering::SeqCst);
            let me = self.clone();
            std::thread::spawn(move || me.serve_one(stream));
        }
        self.stop()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TDLib as a script: each request gets the answer `reply` gives for it, and any updates
    /// it gives with it, in that order, through `pump`.
    type Reply = Box<dyn Fn(&Value) -> Vec<Value> + Send + Sync>;

    struct Fake {
        reply: Reply,
        queue: Mutex<std::collections::VecDeque<Value>>,
    }

    impl Td for Fake {
        fn send(&self, request: &Value) {
            let mut q = self.queue.lock().unwrap();
            for mut v in (self.reply)(request) {
                if v["@extra"] == json!("same") {
                    v["@extra"] = request["@extra"].clone();
                }
                q.push_back(v);
            }
        }
        fn receive(&self, _timeout: f64) -> Option<Value> {
            self.queue.lock().unwrap().pop_front()
        }
    }

    fn server(reply: impl Fn(&Value) -> Vec<Value> + Send + Sync + 'static) -> Arc<Server> {
        let fake = Fake {
            reply: Box::new(reply),
            queue: Mutex::default(),
        };
        let s = Server::new(
            Box::new(fake),
            Params {
                api_id: 1,
                api_hash: "h".into(),
                data_dir: "/nonexistent".into(),
            },
        );
        let me = s.clone();
        std::thread::spawn(move || {
            loop {
                match me.td.receive(0.0) {
                    Some(ev) => me.pump(ev),
                    None => std::thread::sleep(Duration::from_millis(2)),
                }
            }
        });
        s
    }

    fn auth(state: &str) -> Value {
        json!({"@type": "updateAuthorizationState",
               "authorization_state": {"@type": format!("authorizationState{state}")}})
    }

    fn ok() -> Value {
        json!({"@type": "ok", "@extra": "same"})
    }

    fn text(id: i64, chat: i64, user: i64, t: &str, out: bool) -> Value {
        json!({"@type": "message", "id": id, "chat_id": chat, "date": 1796613000 + id,
               "is_outgoing": out, "sender_id": {"@type": "messageSenderUser", "user_id": user},
               "content": {"@type": "messageText", "text": {"text": t}}})
    }

    #[test]
    fn logs_in_step_by_step() {
        let s = server(|r| match r["@type"].as_str().unwrap() {
            "getOption" => vec![auth("WaitTdlibParameters")],
            "setTdlibParameters" => vec![auth("WaitPhoneNumber")],
            "setAuthenticationPhoneNumber" => vec![ok(), auth("WaitCode")],
            "checkAuthenticationCode" if r["code"] == "11111" => {
                vec![
                    json!({"@type": "error", "code": 400, "message": "PHONE_CODE_INVALID",
                            "@extra": "same"}),
                ]
            }
            "checkAuthenticationCode" => vec![ok(), auth("WaitPassword")],
            "checkAuthenticationPassword" => vec![ok(), auth("Ready")],
            "getMe" => vec![json!({"@type": "user", "id": 5, "first_name": "Minh",
                                   "last_name": "Trần", "@extra": "same"})],
            _ => vec![],
        });
        s.td.send(&json!({"@type": "getOption", "name": "version"}));
        let step = |req: Value| -> Result<Value> {
            let mut out = Vec::new();
            s.handle(&req, &mut out)?;
            let v: Value = serde_json::from_slice(&out).unwrap();
            Ok(v["result"].clone())
        };
        assert_eq!(
            step(json!({"cmd": "status"})).unwrap()["state"],
            "WaitPhoneNumber"
        );
        // What the state does not ask for changes nothing.
        assert_eq!(
            step(json!({"cmd": "login", "code": "1"})).unwrap()["state"],
            "WaitPhoneNumber"
        );
        let err = step(json!({"cmd": "read", "chat": "me"})).unwrap_err();
        assert!(err.to_string().contains("not signed in"), "{err}");
        assert_eq!(
            step(json!({"cmd": "login", "phone": "+84000"})).unwrap()["state"],
            "WaitCode"
        );
        let err = step(json!({"cmd": "login", "code": "11111"})).unwrap_err();
        assert_eq!(err.to_string(), "PHONE_CODE_INVALID");
        assert_eq!(
            step(json!({"cmd": "login", "code": "22222"})).unwrap()["state"],
            "WaitPassword"
        );
        let v = step(json!({"cmd": "login", "password": "pw"})).unwrap();
        assert_eq!(v["state"], "Ready");
        assert_eq!(v["me"]["name"], "Minh Trần");
    }

    fn ready_server(reply: impl Fn(&Value) -> Vec<Value> + Send + Sync + 'static) -> Arc<Server> {
        let s = server(move |r| match r["@type"].as_str().unwrap() {
            "getOption" => vec![auth("Ready")],
            "getMe" => vec![json!({"@type": "user", "id": 5, "first_name": "Minh",
                                   "@extra": "same"})],
            _ => reply(r),
        });
        s.td.send(&json!({"@type": "getOption", "name": "version"}));
        s
    }

    fn chat(id: i64, title: &str) -> Value {
        json!({"@type": "chat", "id": id, "title": title, "unread_count": 2,
               "type": {"@type": "chatTypeBasicGroup", "basic_group_id": 1}})
    }

    #[test]
    fn finds_a_chat_by_what_the_user_types() {
        let s = ready_server(|r| match r["@type"].as_str().unwrap() {
            "loadChats" => vec![
                json!({"@type": "updateNewChat", "chat": chat(-1, "Nhóm Dev")}),
                json!({"@type": "updateNewChat", "chat": chat(-2, "Dev ops")}),
                json!({"@type": "updateNewChat", "chat": chat(-3, "Gia đình")}),
                json!({"@type": "error", "code": 404, "message": "Not Found", "@extra": "same"}),
            ],
            "createPrivateChat" => vec![json!({"@type": "chat", "id": 5, "title": "Minh",
                "type": {"@type": "chatTypePrivate", "user_id": 5}, "@extra": "same"})],
            "searchPublicChat" => vec![json!({"@type": "chat", "id": -9, "@extra": "same"})],
            "getChat" => vec![{
                let mut c = chat(r["chat_id"].as_i64().unwrap(), "x");
                c["@extra"] = json!("same");
                c
            }],
            _ => vec![],
        });
        assert_eq!(s.resolve("me").unwrap(), 5);
        assert_eq!(s.resolve("@durov").unwrap(), -9);
        assert_eq!(s.resolve("-42").unwrap(), -42);
        assert_eq!(s.resolve("gia đình").unwrap(), -3);
        // A whole name wins over the names it is a part of.
        assert_eq!(s.resolve("dev ops").unwrap(), -2);
        let err = s.resolve("dev").unwrap_err().to_string();
        assert!(
            err.starts_with("2 chats match") && err.contains("(-1)"),
            "{err}"
        );
        assert!(s.resolve("nobody").is_err());
    }

    #[test]
    fn reads_the_last_messages_oldest_first() {
        // 7 messages, newest id 7; the first ask gets only the newest (as TDLib does). A page
        // starts below `from` (what TDLib does), or at `from` itself (what its docs could mean):
        // either way each message comes once and the read ends.
        for with_from in [false, true] {
            let asks = Arc::new(AtomicUsize::new(0));
            let counted = asks.clone();
            let s = ready_server(move |r| match r["@type"].as_str().unwrap() {
                "getChatHistory" => {
                    counted.fetch_add(1, Ordering::SeqCst);
                    let from = r["from_message_id"].as_i64().unwrap();
                    let limit = r["limit"].as_i64().unwrap();
                    let top = match from {
                        0 => 7,
                        f if with_from => f,
                        f => f - 1,
                    };
                    let take = if from == 0 { 1 } else { limit };
                    let ids: Vec<i64> = (1..=top).rev().take(take as usize).collect();
                    let msgs: Vec<Value> =
                        ids.iter().map(|&i| text(i, -1, 9, "hi", false)).collect();
                    vec![json!({"@type": "messages", "messages": msgs, "@extra": "same"})]
                }
                "getUser" => vec![json!({"@type": "user", "id": 9, "first_name": "Bình",
                                         "@extra": "same"})],
                _ => vec![],
            });
            let (got, more) = s.history(-1, 5).unwrap();
            let ids: Vec<_> = got.iter().map(|m| m["id"].as_i64().unwrap()).collect();
            assert_eq!(ids, [3, 4, 5, 6, 7], "with_from {with_from}");
            assert!(more);
            asks.store(0, Ordering::SeqCst);
            let (got, more) = s.history(-1, 50).unwrap();
            let ids: Vec<_> = got.iter().map(|m| m["id"].as_i64().unwrap()).collect();
            assert_eq!(ids, [1, 2, 3, 4, 5, 6, 7], "with_from {with_from}");
            assert!(!more);
            assert!(asks.load(Ordering::SeqCst) <= 5, "with_from {with_from}");
            assert_eq!(s.print(&got[0])["fromName"], "Bình");
        }
    }

    #[test]
    fn a_send_ends_when_telegram_took_it() {
        let s = ready_server(|r| match r["@type"].as_str().unwrap() {
            "sendMessage" => {
                let t = r["input_message_content"]["text"]["text"].as_str().unwrap();
                let mut pending = text(-100, r["chat_id"].as_i64().unwrap(), 5, t, true);
                pending["sending_state"] = json!({"@type": "messageSendingStatePending"});
                let mut m = pending.clone();
                m["@extra"] = json!("same");
                let mut done = text(777, r["chat_id"].as_i64().unwrap(), 5, t, true);
                let update = if t.contains("FAIL") {
                    json!({"@type": "updateMessageSendFailed", "message": pending,
                           "old_message_id": -100,
                           "error": {"@type": "error", "code": 400, "message": "CHAT_WRITE_FORBIDDEN"}})
                } else {
                    done["sending_state"] = Value::Null;
                    json!({"@type": "updateMessageSendSucceeded", "message": done,
                           "old_message_id": -100})
                };
                // The new message comes first (pending, so not watched), then the outcome.
                vec![
                    m,
                    json!({"@type": "updateNewMessage", "message": pending}),
                    update,
                ]
            }
            "getUser" => vec![json!({"@type": "user", "id": 5, "first_name": "Minh",
                                     "@extra": "same"})],
            _ => vec![],
        });
        let (tx, rx) = channel();
        s.st.lock().unwrap().watchers.push(tx);
        let m = s.send(5, "Dạ, con về liền\n7h nhe").unwrap();
        assert_eq!(m["id"], 777);
        // The watch saw the message once, with the id it keeps.
        let seen: Vec<Value> = rx.try_iter().collect();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0]["id"], 777);
        assert_eq!(s.print(&seen[0])["from"], "me");
        let err = s.send(5, "FAIL").unwrap_err();
        assert_eq!(err.to_string(), "CHAT_WRITE_FORBIDDEN");
    }
}
