//! Slack Web API with a signed-in client's session: the same calls, and the same rights, as
//! Slack's own app. One `Slack` per workspace.

use crate::session::{Workspace, cache_dir};
use crate::text::{escape, fold, ts_to_iso, unescape};
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

const UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36";

/// A Slack API error, with the response kept for `api` and `--json`.
#[derive(Debug)]
pub struct ApiError {
    pub message: String,
    pub response: Value,
}
impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for ApiError {}

/// Form parameters; `None` values are left out, objects are sent as JSON.
#[derive(Default, Clone)]
pub struct P(pub Vec<(String, String)>);
impl P {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn s(mut self, k: &str, v: impl ToString) -> Self {
        self.0.push((k.into(), v.to_string()));
        self
    }
    pub fn o(self, k: &str, v: Option<impl ToString>) -> Self {
        match v {
            Some(v) => self.s(k, v),
            None => self,
        }
    }
    pub fn j(self, k: &str, v: &Value) -> Self {
        self.s(k, v.to_string())
    }
    fn get(&self, k: &str) -> Option<&str> {
        self.0.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str())
    }
    fn set(&mut self, k: &str, v: String) {
        self.0.retain(|(a, _)| a != k);
        self.0.push((k.into(), v));
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub handle: String,
    pub name: String,
    #[serde(rename = "realName", skip_serializing_if = "Option::is_none")]
    pub real_name: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bot: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Conv {
    pub id: String,
    /// channel, private, dm or group
    pub kind: String,
    pub name: String,
    #[serde(rename = "userId", skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
}

/// A chat a command named, with the message or thread a link pointed at.
#[derive(Clone, Debug)]
pub struct ChatRef {
    pub conv: Conv,
    pub thread_ts: Option<String>,
    pub message_ts: Option<String>,
}

pub struct Slack {
    pub ws: Workspace,
    pub api_base: String,
    agent: ureq::Agent,
    cache: PathBuf,
    users: RefCell<Option<HashMap<String, User>>>,
    convs: RefCell<Option<Vec<Conv>>>,
    bots: RefCell<Option<HashMap<String, String>>>,
}

impl Slack {
    pub fn new(ws: Workspace) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout(Duration::from_secs(120))
            .build();
        // A workspace's own host (https://x.slack.com), or a test server on this computer,
        // read the way the HTTP client reads it.
        let api_base = agent
            .get(&ws.url)
            .request_url()
            .ok()
            .and_then(|u| {
                let host = match u.port() {
                    Some(p) => format!("{}:{p}", u.host()),
                    None => u.host().to_string(),
                };
                let base = format!("{}://{host}", u.scheme());
                ((u.scheme() == "https" && is_slack_host(u.host())) || is_loopback(&base))
                    .then_some(base)
            })
            .unwrap_or_else(|| "https://slack.com".into());
        let cache = cache_dir().join("slack-cli").join(&ws.id);
        Slack {
            ws,
            api_base,
            agent,
            cache,
            users: RefCell::default(),
            convs: RefCell::default(),
            bots: RefCell::default(),
        }
    }

    pub fn team_name(&self) -> &str {
        &self.ws.name
    }
    pub fn me(&self) -> &str {
        &self.ws.user_id
    }

    pub fn call(&self, method: &str, params: P) -> Result<Value> {
        self.call_with(method, params, 4)
    }

    pub fn call_with(&self, method: &str, params: P, attempts: u32) -> Result<Value> {
        let mut form: Vec<(String, String)> = vec![("token".into(), self.ws.token.clone())];
        form.extend(params.0);
        let pairs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let url = format!("{}/api/{method}", self.api_base);
        let mut i = 1;
        loop {
            let res = self
                .agent
                .post(&url)
                .set("cookie", &self.ws.cookie)
                .set("user-agent", UA)
                .send_form(&pairs);
            let resp = match res {
                Ok(r) => r,
                Err(ureq::Error::Status(429, r)) if i < attempts => {
                    let wait = r
                        .header("retry-after")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(2u64);
                    std::thread::sleep(Duration::from_secs(wait));
                    i += 1;
                    continue;
                }
                Err(ureq::Error::Status(_, r)) => r,
                Err(e) => {
                    if i < attempts {
                        std::thread::sleep(Duration::from_secs(i as u64));
                        i += 1;
                        continue;
                    }
                    bail!("cannot reach Slack ({e})");
                }
            };
            let status = resp.status();
            let json: Value = resp
                .into_json()
                .map_err(|_| anyhow!("{method}: HTTP {status}"))?;
            if json["ok"].as_bool() != Some(true) {
                let err = json["error"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("HTTP {status}"));
                if matches!(
                    err.as_str(),
                    "invalid_auth" | "not_authed" | "token_revoked"
                ) {
                    bail!(
                        "{}: the session is no longer valid ({err}); sign in to Slack again (slack-cli login)",
                        self.ws.name
                    );
                }
                if err == "ratelimited" && i < attempts {
                    std::thread::sleep(Duration::from_secs(2 * i as u64));
                    i += 1;
                    continue;
                }
                let needed = json["needed"]
                    .as_str()
                    .map(|n| format!(" (needs {n})"))
                    .unwrap_or_default();
                return Err(ApiError {
                    message: format!("{method}: {err}{needed}"),
                    response: json,
                }
                .into());
            }
            return Ok(json);
        }
    }

    /// Follow response_metadata.next_cursor; `key` is the list in each page.
    pub fn paginate(&self, method: &str, params: P, key: &str, max: usize) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        let mut params = params;
        if params.get("limit").is_none() {
            params.set("limit", "200".into());
        }
        loop {
            let r = self.call(method, params.clone())?;
            out.extend(r[key].as_array().cloned().unwrap_or_default());
            let cursor = r["response_metadata"]["next_cursor"].as_str().unwrap_or("");
            let stuck = params.get("cursor").is_some_and(|c| c == cursor);
            if cursor.is_empty() || stuck || out.len() >= max {
                return Ok(out);
            }
            params.set("cursor", cursor.into());
        }
    }

    /// Upload one file's bytes to the URL files.getUploadURLExternal gave.
    pub fn upload(&self, url: &str, name: &str, data: &[u8]) -> Result<()> {
        let boundary = format!("----slackcli{}", uuid::Uuid::new_v4().simple());
        let safe = name.replace(['"', '\r', '\n'], "_");
        let mut body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{safe}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(data);
        body.extend(format!("\r\n--{boundary}--\r\n").into_bytes());
        match self
            .agent
            .post(url)
            .set("user-agent", UA)
            .set(
                "content-type",
                &format!("multipart/form-data; boundary={boundary}"),
            )
            .send_bytes(&body)
        {
            Ok(_) => Ok(()),
            Err(ureq::Error::Status(code, _)) => bail!("upload of {name} failed: HTTP {code}"),
            Err(e) => bail!("upload of {name} failed: {e}"),
        }
    }

    /// A private file (url_private[_download]) with this session. The session only goes
    /// to Slack: a file shared from elsewhere (a "remote" file) can point anywhere.
    pub fn download(&self, url: &str) -> Result<Vec<u8>> {
        let req = self.agent.get(url);
        // the host as the HTTP client itself reads the URL ("\" is a "/" to it, for one)
        let to_slack = req.request_url().is_ok_and(|u| {
            (u.scheme() == "https" && is_slack_host(u.host()))
                || (is_loopback(&self.api_base)
                    && u.port().is_some_and(|p| {
                        format!("{}://{}:{p}", u.scheme(), u.host()) == self.api_base
                    }))
        });
        if !to_slack {
            bail!(
                "not downloading {url}: it is not on Slack, and the Slack session is sent only to Slack; open the link in a browser"
            );
        }
        let resp = req
            .set("cookie", &self.ws.cookie)
            .set("authorization", &format!("Bearer {}", self.ws.token))
            .set("user-agent", UA)
            .call()
            .map_err(|e| anyhow!("download failed: {e}"))?;
        if resp.content_type().starts_with("text/html") {
            bail!("download failed: Slack answered with a sign-in page");
        }
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut resp.into_reader(), &mut buf)?;
        Ok(buf)
    }

    // ---- cache: names only, never messages or tokens ----

    fn read_cache<T: for<'a> Deserialize<'a>>(&self, name: &str, max_age: Duration) -> Option<T> {
        let f = self.cache.join(name);
        let age = SystemTime::now()
            .duration_since(std::fs::metadata(&f).ok()?.modified().ok()?)
            .ok()?;
        if age > max_age {
            return None;
        }
        serde_json::from_slice(&std::fs::read(f).ok()?).ok()
    }

    fn write_cache<T: Serialize>(&self, name: &str, value: &T) {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let _ = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.cache);
        let tmp = self.cache.join(format!(".{name}.{}", std::process::id()));
        let ok = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .and_then(|mut f| {
                std::io::Write::write_all(&mut f, &serde_json::to_vec(value).unwrap_or_default())
            });
        if ok.is_ok() {
            let _ = std::fs::rename(&tmp, self.cache.join(name));
        } else {
            let _ = std::fs::remove_file(tmp);
        }
    }

    /// Forget cached conversations (after joining, leaving, creating one).
    pub fn forget_conversations(&self) {
        *self.convs.borrow_mut() = None;
        let _ = std::fs::remove_file(self.cache.join("conversations.json"));
    }

    // ---- people ----

    pub fn users(&self) -> Result<HashMap<String, User>> {
        if let Some(u) = self.users.borrow().as_ref() {
            return Ok(u.clone());
        }
        let list: Vec<User> = match self.read_cache("users.json", Duration::from_secs(24 * 3600)) {
            Some(l) => l,
            None => {
                let l: Vec<User> = self
                    .paginate(
                        "users.list",
                        P::new().s("limit", 1000),
                        "members",
                        usize::MAX,
                    )?
                    .iter()
                    .map(slim_user)
                    .collect();
                self.write_cache("users.json", &l);
                l
            }
        };
        let map: HashMap<String, User> = list.into_iter().map(|u| (u.id.clone(), u)).collect();
        *self.users.borrow_mut() = Some(map.clone());
        Ok(map)
    }

    pub fn user(&self, id: &str) -> User {
        if let Ok(users) = self.users()
            && let Some(u) = users.get(id)
        {
            return u.clone();
        }
        match self.call("users.info", P::new().s("user", id)) {
            Ok(r) => {
                let u = slim_user(&r["user"]);
                let mut users = self.users.borrow_mut();
                if let Some(map) = users.as_mut() {
                    map.insert(u.id.clone(), u.clone());
                    let list: Vec<&User> = map.values().collect();
                    self.write_cache("users.json", &list);
                }
                u
            }
            Err(_) => User {
                id: id.into(),
                handle: id.into(),
                name: id.into(),
                real_name: None,
                deleted: false,
                bot: false,
            },
        }
    }

    pub fn user_name(&self, id: &str) -> String {
        if id.is_empty() {
            return String::new();
        }
        if id == self.me() {
            return "me".into();
        }
        self.user(id).name
    }

    fn bot_name(&self, id: &str) -> String {
        let mut bots = self.bots.borrow_mut();
        let map = bots.get_or_insert_with(|| {
            self.read_cache("bots.json", Duration::from_secs(7 * 86400))
                .unwrap_or_default()
        });
        if let Some(n) = map.get(id) {
            return n.clone();
        }
        let name = self
            .call("bots.info", P::new().s("bot", id))
            .ok()
            .and_then(|r| r["bot"]["name"].as_str().map(str::to_string))
            .unwrap_or_else(|| "bot".into());
        map.insert(id.into(), name.clone());
        self.write_cache("bots.json", map);
        name
    }

    /// A person: "me", an id, "@handle" or a name (accents optional). A unique part of a
    /// name is enough only when `strict` is off (reading); acting on someone needs the
    /// whole name, so "an" never means "Tuấn".
    pub fn resolve_user(&self, query: &str, strict: bool) -> Result<User> {
        let q = query.trim();
        if q == "me" || q == "@me" {
            return Ok(self.user(self.me()));
        }
        let users = self.users()?;
        if let Some(u) = users.get(q) {
            return Ok(u.clone());
        }
        let fq = fold(q.trim_start_matches('@'));
        let live: Vec<&User> = users.values().filter(|u| !u.deleted).collect();
        let keys = |u: &User| {
            [
                Some(u.name.clone()),
                Some(u.handle.clone()),
                u.real_name.clone(),
            ]
        };
        let mut hits: Vec<&User> = live
            .iter()
            .copied()
            .filter(|u| keys(u).iter().flatten().any(|n| fold(n) == fq))
            .collect();
        let mut partial = false;
        if hits.is_empty() && !fq.is_empty() {
            partial = true;
            hits = live
                .iter()
                .copied()
                .filter(|u| keys(u).iter().flatten().any(|n| fold(n).contains(&fq)))
                .collect();
        }
        if partial && strict && !hits.is_empty() {
            bail!(
                "no one is called exactly \"{q}\" in {}; did you mean {}? Give the whole name, @handle or id",
                self.ws.name,
                hits.iter()
                    .take(8)
                    .map(|u| format!("{} (@{}, {})", u.name, u.handle, u.id))
                    .collect::<Vec<_>>()
                    .join("; ")
            );
        }
        match hits.len() {
            1 => Ok(hits[0].clone()),
            0 => bail!("no one called \"{q}\" in {}", self.ws.name),
            _ => bail!(
                "\"{q}\" matches several people in {}: {}",
                self.ws.name,
                hits.iter()
                    .take(8)
                    .map(|u| format!("{} (@{}, {})", u.name, u.handle, u.id))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
        }
    }

    // ---- conversations the user is in ----

    pub fn conversations(&self) -> Result<Vec<Conv>> {
        if let Some(c) = self.convs.borrow().as_ref() {
            return Ok(c.clone());
        }
        let list: Vec<Conv> = match self.read_cache("conversations.json", Duration::from_secs(600))
        {
            Some(l) => l,
            None => {
                let raw = self.paginate(
                    "users.conversations",
                    P::new()
                        .s("types", "public_channel,private_channel,mpim,im")
                        .s("exclude_archived", true)
                        .s("limit", 1000),
                    "channels",
                    usize::MAX,
                )?;
                let l: Vec<Conv> = raw.iter().map(|c| self.slim_conversation(c)).collect();
                self.write_cache("conversations.json", &l);
                l
            }
        };
        *self.convs.borrow_mut() = Some(list.clone());
        Ok(list)
    }

    pub fn slim_conversation(&self, c: &Value) -> Conv {
        let flag = |k: &str| c[k].as_bool().unwrap_or(false);
        let kind = if flag("is_im") {
            "dm"
        } else if flag("is_mpim") {
            "group"
        } else if flag("is_private") || flag("is_group") {
            "private"
        } else {
            "channel"
        };
        let raw_name = c["name"].as_str().unwrap_or("");
        let user_id = c["user"].as_str().map(str::to_string);
        let name = match kind {
            "dm" => match user_id.as_deref() {
                Some(u) if u == self.me() => "me".into(),
                Some(u) => format!("@{}", self.user_name(u)),
                None => raw_name.to_string(),
            },
            "group" => {
                // mpdm-a--b--c-1
                let inner = raw_name.trim_start_matches("mpdm-");
                let inner = inner
                    .rsplit_once('-')
                    .filter(|(_, n)| n.bytes().all(|b| b.is_ascii_digit()))
                    .map_or(inner, |(a, _)| a);
                let users = self.users().unwrap_or_default();
                let by_handle: HashMap<&str, &str> = users
                    .values()
                    .map(|u| (u.handle.as_str(), u.name.as_str()))
                    .collect();
                let me = users.get(self.me()).map(|u| u.handle.as_str());
                inner
                    .split("--")
                    .filter(|h| Some(*h) != me)
                    .map(|h| by_handle.get(h).copied().unwrap_or(h).to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
            _ => format!("#{raw_name}"),
        };
        let topic = [&c["topic"]["value"], &c["purpose"]["value"]]
            .into_iter()
            .filter_map(|v| v.as_str())
            .find(|s| !s.is_empty())
            .map(str::to_string);
        Conv {
            id: c["id"].as_str().unwrap_or("").into(),
            kind: kind.into(),
            name,
            user_id,
            topic,
        }
    }

    pub fn conversation_info(&self, id: &str) -> Conv {
        let known = self
            .conversations()
            .ok()
            .and_then(|cs| cs.into_iter().find(|c| c.id == id));
        known.unwrap_or_else(
            || match self.call("conversations.info", P::new().s("channel", id)) {
                Ok(r) => self.slim_conversation(&r["channel"]),
                Err(_) => Conv {
                    id: id.into(),
                    kind: "channel".into(),
                    name: id.into(),
                    user_id: None,
                    topic: None,
                },
            },
        )
    }

    /// A chat given as an id (C…/D…/G…), "#channel", "@person", a person's name, a group's
    /// members, "me" (your own DM), or a message link. Exact names win: a chat, then a
    /// person. A unique part of a name is enough only when `strict` is off (reading), so a
    /// message for "lan" never lands in "#plan-q4".
    pub fn resolve(&self, query: &str, strict: bool) -> Result<ChatRef> {
        let q = query.trim();
        if q.is_empty() {
            bail!("which chat?");
        }
        let link = regex::Regex::new(r"/archives/([CDG][A-Z0-9]+)(?:/p(\d{10})(\d{6}))?").unwrap();
        let thread_param = regex::Regex::new(r"[?&]thread_ts=(\d+\.\d+)").unwrap();
        let id_re = regex::Regex::new(r"^[CDG][A-Z0-9]{6,}$").unwrap();
        // an id has digits; "GENERAL" is a name
        let id_like = id_re.is_match(q) && q.chars().any(|c| c.is_ascii_digit());
        if let Some(m) = link
            .captures(q)
            .or_else(|| id_like.then(|| id_re.captures(q)).flatten())
        {
            let id = m.get(1).map_or(q, |g| g.as_str());
            let ts = m
                .get(2)
                .zip(m.get(3))
                .map(|(a, b)| format!("{}.{}", a.as_str(), b.as_str()));
            let thread = thread_param
                .captures(q)
                .map(|c| c[1].to_string())
                .or(ts.clone());
            return Ok(ChatRef {
                conv: self.conversation_info(id),
                thread_ts: thread,
                message_ts: ts,
            });
        }
        if q == "me" || q == "@me" {
            return self.open_dm(&[self.me().to_string()]);
        }
        let convs = self.conversations()?;
        let fq = fold(q.trim_start_matches(['#', '@']));
        let want: Option<&[&str]> = if q.starts_with('#') {
            Some(&["channel", "private"])
        } else if q.starts_with('@') {
            Some(&["dm"])
        } else {
            None
        };
        let pool: Vec<&Conv> = convs
            .iter()
            .filter(|c| want.is_none_or(|w| w.contains(&c.kind.as_str())))
            .collect();
        let name = |c: &Conv| fold(c.name.trim_start_matches(['#', '@']));
        let mut hits: Vec<&Conv> = pool.iter().copied().filter(|c| name(c) == fq).collect();
        // a person by their exact name, @handle or id (a DM not open yet, or named otherwise)
        if hits.is_empty() && !q.starts_with('#') {
            match self.resolve_user(q, true) {
                Ok(u) => {
                    let dm = convs
                        .iter()
                        .find(|c| c.kind == "dm" && c.user_id.as_deref() == Some(u.id.as_str()));
                    return match dm {
                        Some(c) => Ok(ChatRef {
                            conv: c.clone(),
                            thread_ts: None,
                            message_ts: None,
                        }),
                        None => self.open_dm(&[u.id]),
                    };
                }
                Err(e) if e.to_string().contains("several") => return Err(e),
                Err(_) => {}
            }
        }
        let mut partial = false;
        if hits.is_empty() && !fq.is_empty() {
            partial = true;
            hits = pool
                .iter()
                .copied()
                .filter(|c| name(c).contains(&fq))
                .collect();
        }
        // when reading, a unique part of a person's name
        if hits.is_empty() && !q.starts_with('#') && !strict {
            match self.resolve_user(q, false) {
                Ok(u) => return self.open_dm(&[u.id]),
                Err(e) if e.to_string().contains("several") => return Err(e),
                Err(_) => {}
            }
        }
        if partial && strict {
            let mut like: Vec<String> = hits
                .iter()
                .map(|c| format!("{} ({})", c.name, c.id))
                .collect();
            if !q.starts_with('#') {
                let users = self.users()?;
                like.extend(
                    users
                        .values()
                        .filter(|u| !u.deleted)
                        .filter(|u| {
                            [Some(&u.name), Some(&u.handle), u.real_name.as_ref()]
                                .into_iter()
                                .flatten()
                                .any(|n| fold(n).contains(&fq))
                        })
                        .filter(|u| {
                            !hits
                                .iter()
                                .any(|c| c.user_id.as_deref() == Some(u.id.as_str()))
                        })
                        .map(|u| format!("{} (@{}, {})", u.name, u.handle, u.id)),
                );
            }
            if !like.is_empty() {
                like.truncate(8);
                bail!(
                    "no chat or person is called exactly \"{q}\" in {}; did you mean {}? Give the whole name or the id",
                    self.ws.name,
                    like.join("; ")
                );
            }
        }
        match hits.len() {
            1 => Ok(ChatRef {
                conv: hits[0].clone(),
                thread_ts: None,
                message_ts: None,
            }),
            0 => bail!("no chat \"{q}\" in {}", self.ws.name),
            _ => bail!(
                "\"{q}\" matches several chats in {}: {}",
                self.ws.name,
                hits.iter()
                    .take(8)
                    .map(|c| format!("{} ({})", c.name, c.id))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
        }
    }

    /// A DM with one person, or a group DM with several.
    pub fn open_dm(&self, users: &[String]) -> Result<ChatRef> {
        let r = self.call(
            "conversations.open",
            P::new().s("users", users.join(",")).s("return_im", true),
        )?;
        let mut c = r["channel"].clone();
        if users.len() == 1 {
            c["is_im"] = json!(true);
            c["user"] = json!(users[0]);
        }
        let conv = if users.len() == 1 || c["name"].is_string() {
            self.slim_conversation(&c)
        } else {
            self.conversation_info(c["id"].as_str().unwrap_or(""))
        };
        Ok(ChatRef {
            conv,
            thread_ts: None,
            message_ts: None,
        })
    }

    // ---- messages ----

    /// A message as the CLI shows it: {ts, time, from, fromName, text, threadTs?, replies?, ...}.
    pub fn normalize(&self, m: &Value) -> Value {
        let user = m["user"].as_str().unwrap_or("");
        let from = if !user.is_empty() && user == self.me() {
            "me".to_string()
        } else {
            m["user"]
                .as_str()
                .or(m["bot_id"].as_str())
                .unwrap_or("")
                .to_string()
        };
        let from_name = if !user.is_empty() {
            self.user_name(user)
        } else if let Some(n) = m["username"].as_str().or(m["bot_profile"]["name"].as_str()) {
            n.to_string()
        } else if let Some(b) = m["bot_id"].as_str() {
            self.bot_name(b)
        } else {
            String::new()
        };
        let ts = m["ts"].as_str().unwrap_or("");
        let mut out = json!({
            "ts": ts,
            "time": ts_to_iso(ts),
            "from": from,
            "fromName": from_name,
            "text": self.plain_text(&message_text(m)),
        });
        if let Some(s) = m["subtype"].as_str() {
            out["subtype"] = json!(s);
        }
        if let Some(t) = m["thread_ts"].as_str() {
            out["threadTs"] = json!(t);
        }
        if let Some(n) = m["reply_count"].as_u64().filter(|n| *n > 0) {
            out["replies"] = json!(n);
        }
        if m["edited"].is_object() {
            out["edited"] = json!(true);
        }
        if let Some(files) = m["files"].as_array().filter(|f| !f.is_empty()) {
            out["files"] = files
                .iter()
                .map(|f| {
                    json!({
                        "id": f["id"],
                        "name": f["name"].as_str().or(f["title"].as_str()),
                        "type": f["filetype"].as_str().or(f["mimetype"].as_str()),
                        "size": f["size"],
                        "url": f["url_private"].as_str().or(f["permalink"].as_str()),
                    })
                })
                .collect();
        }
        if let Some(rs) = m["reactions"].as_array().filter(|r| !r.is_empty()) {
            out["reactions"] = rs
                .iter()
                .map(|r| {
                    json!(format!(
                        ":{}: {}",
                        r["name"].as_str().unwrap_or(""),
                        r["count"]
                    ))
                })
                .collect();
        }
        out
    }

    /// Slack markup to readable text: <@U1> -> @Name, <#C1|x> -> #x, <url|label>.
    pub fn plain_text(&self, s: &str) -> String {
        let re = regex::Regex::new(r"<([^<>]+)>").unwrap();
        let mut out = String::new();
        let mut last = 0;
        for m in re.captures_iter(s) {
            let whole = m.get(0).unwrap();
            out.push_str(&s[last..whole.start()]);
            let inner = &m[1];
            let (target, label) = match inner.split_once('|') {
                Some((t, l)) => (t, Some(l)),
                None => (inner, None),
            };
            let piece = if let Some(u) = target.strip_prefix('@') {
                format!(
                    "@{}",
                    label
                        .map(str::to_string)
                        .unwrap_or_else(|| self.user_name(u))
                )
            } else if let Some(c) = target.strip_prefix('#') {
                match label {
                    Some(l) => format!("#{l}"),
                    None => self
                        .conversations()
                        .ok()
                        .and_then(|cs| cs.into_iter().find(|x| x.id == c).map(|x| x.name))
                        .unwrap_or_else(|| target.to_string()),
                }
            } else if target.starts_with("!subteam") {
                label.unwrap_or("@group").to_string()
            } else if target.starts_with("!date") {
                label.unwrap_or(target).to_string()
            } else if let Some(b) = target.strip_prefix('!') {
                format!("@{b}")
            } else {
                match label {
                    Some(l) if l != target && format!("mailto:{l}") != target => {
                        format!("{l} ({target})")
                    }
                    Some(l) => l.to_string(),
                    None => target.to_string(),
                }
            };
            out.push_str(&piece);
            last = whole.end();
        }
        out.push_str(&s[last..]);
        unescape(&out)
    }

    /// Text to send: & < > escaped, "@Name" of someone in this workspace becomes a mention,
    /// @here / @channel / @everyone become Slack's.
    pub fn markup(&self, text: &str) -> String {
        use unicode_normalization::UnicodeNormalization;
        let s = escape(&text.nfc().collect::<String>());
        if !s.contains('@') {
            return s;
        }
        let users: Vec<User> = self
            .users()
            .unwrap_or_default()
            .into_values()
            .filter(|u| !u.deleted)
            .collect();
        let mut by_key: HashMap<String, Option<String>> = HashMap::new();
        for u in &users {
            for k in [Some(&u.handle), Some(&u.name), u.real_name.as_ref()]
                .into_iter()
                .flatten()
            {
                if k.is_empty() {
                    continue;
                }
                let f = fold(k);
                let entry = by_key.entry(f).or_insert_with(|| Some(u.id.clone()));
                if entry.as_deref() != Some(u.id.as_str()) {
                    *entry = None; // two people share it
                }
            }
        }
        // longest names first, so "@Lê Hoàng" wins over "@Lê"
        let mut keys: Vec<(&String, &String)> = by_key
            .iter()
            .filter_map(|(k, v)| v.as_ref().map(|v| (k, v)))
            .collect();
        keys.sort_by(|a, b| {
            b.0.chars()
                .count()
                .cmp(&a.0.chars().count())
                .then(a.0.cmp(b.0))
        });

        let chars: Vec<char> = s.chars().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let at_start = i == 0 || chars[i - 1].is_whitespace() || chars[i - 1] == '(';
            if c != '@' || !at_start {
                out.push(c);
                i += 1;
                continue;
            }
            // @here / @channel / @everyone
            let rest: String = chars[i + 1..].iter().collect();
            let special = ["here", "channel", "everyone"].into_iter().find(|w| {
                rest.starts_with(w)
                    && rest[w.len()..]
                        .chars()
                        .next()
                        .is_none_or(|n| n.is_whitespace() || ".,!?:;)".contains(n))
            });
            if let Some(w) = special {
                out.push_str(&format!("<!{w}>"));
                i += 1 + w.len();
                continue;
            }
            // the name runs to the next @, < or line end
            let end = chars[i + 1..]
                .iter()
                .position(|&ch| ch == '@' || ch == '<' || ch == '\n')
                .map_or(chars.len(), |p| i + 1 + p);
            let name: String = chars[i + 1..end].iter().collect();
            let folded: Vec<char> = fold(&name).chars().collect();
            let hit = if name.starts_with(char::is_whitespace) || name.is_empty() {
                None
            } else {
                keys.iter().find(|(k, _)| {
                    let k: Vec<char> = k.chars().collect();
                    folded.starts_with(&k)
                        && folded.get(k.len()).is_none_or(|n| !n.is_alphanumeric())
                })
            };
            match hit {
                Some((k, id)) => {
                    let n = k.chars().count();
                    out.push_str(&format!("<@{id}>"));
                    i += 1 + n;
                }
                None => {
                    out.push('@');
                    i += 1;
                }
            }
        }
        out
    }

    /// Messages of a chat (or a thread), oldest first.
    pub fn history(
        &self,
        channel: &str,
        limit: usize,
        before: Option<&str>,
        since_ms: Option<i64>,
        all: bool,
        thread: Option<&str>,
    ) -> Result<(Vec<Value>, bool)> {
        let want = if all || since_ms.is_some() {
            usize::MAX
        } else {
            limit.clamp(1, 1000)
        };
        let oldest = since_ms.map(|ms| format!("{:.6}", ms as f64 / 1000.0));
        let mut msgs: Vec<Value> = Vec::new();
        let mut cursor: Option<String> = None;
        let mut has_more;
        loop {
            let base = P::new()
                .s("channel", channel)
                .o("cursor", cursor.clone())
                .o("latest", before)
                .o("oldest", oldest.clone())
                .s("inclusive", false);
            let r = match thread {
                Some(t) => self.call("conversations.replies", base.s("ts", t).s("limit", 200))?,
                None => self.call(
                    "conversations.history",
                    base.s("limit", 200.min(want - msgs.len())),
                )?,
            };
            msgs.extend(r["messages"].as_array().cloned().unwrap_or_default());
            let next = r["response_metadata"]["next_cursor"]
                .as_str()
                .filter(|c| !c.is_empty())
                .map(str::to_string);
            let stuck = next.is_some() && next == cursor;
            cursor = next;
            has_more = r["has_more"].as_bool().unwrap_or(false) && cursor.is_some();
            // a thread comes oldest first: read it to the end to have its latest replies
            let enough = thread.is_none() && msgs.len() >= want;
            if cursor.is_none() || stuck || enough || msgs.len() >= 50_000 {
                break;
            }
        }
        let key = |m: &Value| {
            m["ts"]
                .as_str()
                .and_then(|t| t.parse::<f64>().ok())
                .unwrap_or(0.0)
        };
        msgs.sort_by(|a, b| key(a).total_cmp(&key(b)));
        // a thread's parent may come again on every page
        let mut seen = std::collections::HashSet::new();
        msgs.retain(|m| m["ts"].as_str().is_none_or(|t| seen.insert(t.to_string())));
        match thread {
            None if msgs.len() > want => {
                msgs.drain(..msgs.len() - want);
                has_more = true;
            }
            // the parent, then the last `want` replies (want is usize::MAX for --all/--since)
            Some(t) if msgs.len() > want.saturating_add(1) => {
                let parent = msgs.iter().position(|m| m["ts"].as_str() == Some(t));
                let keep_from = msgs.len() - want;
                let mut kept: Vec<Value> = parent
                    .filter(|&i| i < keep_from)
                    .map(|i| msgs[i].clone())
                    .into_iter()
                    .collect();
                kept.extend(msgs.drain(keep_from..));
                msgs = kept;
                has_more = true;
            }
            _ => {}
        }
        Ok((msgs.iter().map(|m| self.normalize(m)).collect(), has_more))
    }

    /// One message by its ts, top-level or in a thread.
    pub fn message_at(&self, channel: &str, ts: &str, thread: Option<&str>) -> Option<Value> {
        let exact = |r: Value| {
            r["messages"]
                .as_array()?
                .iter()
                .find(|m| m["ts"].as_str() == Some(ts))
                .cloned()
        };
        let p = P::new()
            .s("channel", channel)
            .s("latest", ts)
            .s("oldest", ts)
            .s("inclusive", true)
            .s("limit", 1);
        if let Some(m) = self
            .call("conversations.history", p.clone())
            .ok()
            .and_then(exact)
        {
            return Some(m);
        }
        self.call("conversations.replies", p.s("ts", thread.unwrap_or(ts)))
            .ok()
            .and_then(exact)
    }

    /// The newest message of mine in a chat or thread ("last" in edit/delete).
    pub fn my_last_message(&self, channel: &str, thread: Option<&str>) -> Result<String> {
        let all = match thread {
            // oldest first: the whole thread, so "last" is the newest
            Some(t) => self.paginate(
                "conversations.replies",
                P::new().s("channel", channel).s("ts", t).s("limit", 200),
                "messages",
                50_000,
            )?,
            None => self.call(
                "conversations.history",
                P::new().s("channel", channel).s("limit", 100),
            )?["messages"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
        };
        let mut mine: Vec<&Value> = all
            .iter()
            .filter(|m| m["user"].as_str() == Some(self.me()))
            .collect();
        mine.sort_by(|a, b| {
            let k = |m: &Value| {
                m["ts"]
                    .as_str()
                    .and_then(|t| t.parse::<f64>().ok())
                    .unwrap_or(0.0)
            };
            k(b).total_cmp(&k(a))
        });
        mine.first()
            .and_then(|m| m["ts"].as_str().map(str::to_string))
            .ok_or_else(|| anyhow!("no recent message of yours there"))
    }

    pub fn permalink(&self, channel: &str, ts: &str) -> Option<String> {
        self.call(
            "chat.getPermalink",
            P::new().s("channel", channel).s("message_ts", ts),
        )
        .ok()
        .and_then(|r| r["permalink"].as_str().map(str::to_string))
    }

    /// Rich-text blocks for drafts and scheduled messages, from markup() text.
    pub fn rich_text_blocks(&self, markup: &str) -> Value {
        let re = regex::Regex::new(r"<(@[UW][A-Z0-9]+|!here|!channel|!everyone)>").unwrap();
        let mut elements = Vec::new();
        let mut last = 0;
        for m in re.captures_iter(markup) {
            let whole = m.get(0).unwrap();
            if whole.start() > last {
                elements
                    .push(json!({"type": "text", "text": unescape(&markup[last..whole.start()])}));
            }
            let t = &m[1];
            elements.push(match t.strip_prefix('@') {
                Some(u) => json!({"type": "user", "user_id": u}),
                None => json!({"type": "broadcast", "range": &t[1..]}),
            });
            last = whole.end();
        }
        if last < markup.len() {
            elements.push(json!({"type": "text", "text": unescape(&markup[last..])}));
        }
        json!([{"type": "rich_text", "elements": [{"type": "rich_text_section", "elements": elements}]}])
    }
}

/// slack.com or a subdomain of it (x.slack.com, files.slack.com, ...), with an optional
/// port; never "user@host" or "evilslack.com".
pub fn is_slack_host(host: &str) -> bool {
    if host.contains('@') {
        return false;
    }
    let h = host.split(':').next().unwrap_or("").to_ascii_lowercase();
    h == "slack.com" || h.ends_with(".slack.com")
}

/// A test server on this computer (http://127.0.0.1:port, http://localhost:port).
fn is_loopback(base: &str) -> bool {
    let Some(rest) = base.strip_prefix("http://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("");
    !host.contains('@')
        && matches!(
            host.rsplit_once(':').map_or(host, |(h, _)| h),
            "127.0.0.1" | "localhost" | "[::1]"
        )
}

pub fn slim_user(u: &Value) -> User {
    let p = &u["profile"];
    let nonempty = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_string);
    let handle = u["name"].as_str().unwrap_or("").to_string();
    let real = nonempty(&p["real_name"]).or_else(|| nonempty(&u["real_name"]));
    User {
        id: u["id"].as_str().unwrap_or("").into(),
        name: nonempty(&p["display_name"])
            .or_else(|| real.clone())
            .unwrap_or_else(|| handle.clone()),
        handle,
        real_name: real,
        deleted: u["deleted"].as_bool().unwrap_or(false),
        bot: u["is_bot"].as_bool().unwrap_or(false),
    }
}

/// Text of a message, falling back to blocks and attachments (bots, apps).
pub fn message_text(m: &Value) -> String {
    if let Some(t) = m["text"].as_str().filter(|t| !t.is_empty()) {
        return t.to_string();
    }
    let mut bits: Vec<String> = Vec::new();
    for b in m["blocks"].as_array().into_iter().flatten() {
        if let Some(t) = b["text"]["text"].as_str() {
            bits.push(t.into());
        }
        for f in b["fields"].as_array().into_iter().flatten() {
            if let Some(t) = f["text"].as_str() {
                bits.push(t.into());
            }
        }
        // rich_text blocks (drafts)
        for el in b["elements"].as_array().into_iter().flatten() {
            let text: String = el["elements"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|e| match e["type"].as_str() {
                    Some("user") => format!("<@{}>", e["user_id"].as_str().unwrap_or("")),
                    Some("broadcast") => format!("<!{}>", e["range"].as_str().unwrap_or("")),
                    Some("link") => e["url"].as_str().unwrap_or("").to_string(),
                    Some("emoji") => format!(":{}:", e["name"].as_str().unwrap_or("")),
                    _ => escape(e["text"].as_str().unwrap_or("")),
                })
                .collect();
            if !text.is_empty() {
                bits.push(text);
            }
        }
    }
    for a in m["attachments"].as_array().into_iter().flatten() {
        let parts: Vec<&str> = [
            &a["pretext"],
            &a["title"],
            if a["text"].is_string() {
                &a["text"]
            } else {
                &a["fallback"]
            },
        ]
        .into_iter()
        .filter_map(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .collect();
        bits.push(parts.join("\n"));
    }
    bits.retain(|b| !b.is_empty());
    bits.join("\n")
}

/// The signed-in workspaces; `pick` is a name, domain or id (any unique part).
pub fn open_workspaces(pick: Option<&str>) -> Result<Vec<Slack>> {
    let (all, problems) = crate::session::workspaces();
    if all.is_empty() {
        let why = if problems.is_empty() {
            String::new()
        } else {
            format!("\n  {}", problems.join("\n  "))
        };
        bail!(
            "not signed in to Slack on this computer: sign in in the Slack app (slack-cli login){why}"
        );
    }
    let Some(pick) = pick else {
        return Ok(all.into_iter().map(Slack::new).collect());
    };
    let f = fold(pick);
    let mut hits: Vec<&Workspace> = all
        .iter()
        .filter(|w| [&w.id, &w.domain, &w.name].iter().any(|x| fold(x) == f))
        .collect();
    if hits.is_empty() {
        hits = all
            .iter()
            .filter(|w| [&w.domain, &w.name].iter().any(|x| fold(x).contains(&f)))
            .collect();
    }
    if hits.len() != 1 {
        bail!(
            "{} workspaces match \"{pick}\"; signed in: {}",
            if hits.is_empty() { "no" } else { "several" },
            all.iter()
                .map(|w| format!("{} ({})", w.name, w.domain))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(vec![Slack::new(hits[0].clone())])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_session_goes_only_to_slack() {
        for ok in [
            "slack.com",
            "files.slack.com",
            "dsai.slack.com:443",
            "X.Slack.com",
        ] {
            assert!(is_slack_host(ok), "{ok}");
        }
        for bad in [
            "evilslack.com",
            "slack.com.evil.net",
            "slack.com@evil.net",
            "files.example.net",
            "",
        ] {
            assert!(!is_slack_host(bad), "{bad}");
        }
        assert!(is_loopback("http://127.0.0.1:8080"));
        assert!(!is_loopback("https://127.0.0.1:8080"));
        assert!(!is_loopback("http://127.0.0.1@evil.net"));
    }
}
