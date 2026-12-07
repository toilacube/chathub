//! The real binary against a synthetic Slack profile (token in LevelDB, an encrypted cookie in
//! SQLite) and a fake Slack Web API on 127.0.0.1. No network, no real profile.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
struct Call {
    method: String,
    p: Vec<(String, String)>,
}
impl Call {
    fn get(&self, k: &str) -> Option<&str> {
        self.p.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str())
    }
}

fn varint(mut n: usize) -> Vec<u8> {
    let mut b = Vec::new();
    loop {
        let mut x = (n & 0x7f) as u8;
        n >>= 7;
        if n > 0 {
            x |= 0x80;
        }
        b.push(x);
        if n == 0 {
            return b;
        }
    }
}

fn make_profile(dir: &Path, team_url: &str) {
    use aes::cipher::{BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
    use sha2::Digest;
    let ldb = dir.join("Local Storage/leveldb");
    std::fs::create_dir_all(&ldb).unwrap();
    let cfg = json!({"teams": {"T1": {"id": "T1", "name": "Test Team", "domain": "testteam", "url": team_url,
        "token": "xoxc-test-token", "user_id": "UME"}}, "orderedTeamIds": ["T1"]})
    .to_string();
    let key = b"_https://app.slack.com\0\x01localConfig_v2".to_vec();
    let mut value = vec![1u8];
    value.extend(cfg.bytes());
    let mut data = 1u64.to_le_bytes().to_vec();
    data.extend(1u32.to_le_bytes());
    data.push(1);
    data.extend(varint(key.len()));
    data.extend(&key);
    data.extend(varint(value.len()));
    data.extend(&value);
    let mut rec = vec![0u8; 7];
    rec[4..6].copy_from_slice(&(data.len() as u16).to_le_bytes());
    rec[6] = 1;
    rec.extend(data);
    std::fs::write(ldb.join("000003.log"), rec).unwrap();

    let db = rusqlite::Connection::open(dir.join("Cookies")).unwrap();
    db.execute_batch(
        "create table meta(key text, value text); insert into meta values('version','24');
         create table cookies(host_key text, name text, value text, encrypted_value blob);",
    )
    .unwrap();
    let mut k = [0u8; 16];
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(b"peanuts", b"saltysalt", 1, &mut k);
    for (name, value) in [("d", "xoxd-abc%2Fdef%3D"), ("d-s", "123")] {
        let mut plain = sha2::Sha256::digest(b".slack.com").to_vec();
        plain.extend(value.as_bytes());
        let enc = cbc::Encryptor::<aes::Aes128>::new(&k.into(), &[b' '; 16].into())
            .encrypt_padded_vec_mut::<Pkcs7>(&plain);
        let enc = [b"v10".to_vec(), enc].concat();
        db.execute(
            "insert into cookies values ('.slack.com', ?1, '', ?2)",
            rusqlite::params![name, enc],
        )
        .unwrap();
    }
}

fn history() -> Vec<Value> {
    (0..450)
        .map(|i| {
            json!({"type": "message", "user": if i % 2 == 1 { "UME" } else { "U2" },
                   "text": format!("msg {i} <@U2> <https://x.dev|x>"), "ts": format!("{}.000100", 1790000000 + i * 60)})
        })
        .collect()
}

fn answer(method: &str, p: &[(String, String)]) -> Value {
    let get = |k: &str| p.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str());
    let ok = |mut v: Value| {
        v["ok"] = json!(true);
        v
    };
    match method {
        "auth.test" => ok(json!({"user": "me", "user_id": "UME", "team": "Test Team"})),
        "users.list" => ok(json!({"members": [
            {"id": "UME", "name": "me", "profile": {"display_name": "Lê Hoàng"}},
            {"id": "U2", "name": "thuy", "profile": {"real_name": "Thuy Hoang"}},
            {"id": "U3", "name": "le", "profile": {"display_name": "Lê"}},
            {"id": "U4", "name": "lananh", "profile": {"real_name": "Lan Anh"}}]})),
        "users.conversations" => ok(json!({"channels": [
            {"id": "C0AAAA01", "name": "general", "is_channel": true},
            {"id": "C0AAAA02", "name": "general-vn", "is_channel": true},
            {"id": "C0AAAA03", "name": "plan-q4", "is_channel": true},
            {"id": "D0AAAA01", "is_im": true, "user": "U2"},
            {"id": "D0AAAAME", "is_im": true, "user": "UME"}]})),
        "conversations.open" => ok(json!({"channel": {"id": "D0AAAAME"}})),
        "conversations.list" => ok(json!({"channels": [
            {"id": "C0AAAA09", "name": "release-notes", "is_channel": true}]})),
        "conversations.join" => ok(json!({"channel":
            {"id": get("channel"), "name": "release-notes", "is_channel": true}})),
        "conversations.history" => {
            let latest = get("latest").and_then(|v| v.parse::<f64>().ok());
            let oldest = get("oldest").and_then(|v| v.parse::<f64>().ok());
            let inclusive = get("inclusive") == Some("true");
            let mut list: Vec<Value> = history()
                .into_iter()
                .filter(|m| {
                    let t: f64 = m["ts"].as_str().unwrap().parse().unwrap();
                    latest.is_none_or(|l| if inclusive { t <= l } else { t < l })
                        && oldest.is_none_or(|o| if inclusive { t >= o } else { t > o })
                })
                .collect();
            list.reverse();
            let start: usize = get("cursor").and_then(|c| c.parse().ok()).unwrap_or(0);
            let limit: usize = get("limit").and_then(|c| c.parse().ok()).unwrap_or(100);
            let page: Vec<Value> = list.iter().skip(start).take(limit).cloned().collect();
            let more = start + page.len() < list.len();
            ok(json!({"messages": page, "has_more": more,
                "response_metadata": {"next_cursor": if more { (start + page.len()).to_string() } else { String::new() }}}))
        }
        // a thread of 250 replies, oldest first, 200 a page
        "conversations.replies" => {
            let all: Vec<Value> = (0..=250)
                .map(|i| {
                    json!({"type": "message", "user": if i % 2 == 1 { "UME" } else { "U2" },
                    "text": format!("reply {i}"), "thread_ts": "1790000000.000100",
                    "ts": format!("{}.000100", 1790000000 + i * 60)})
                })
                .collect();
            let start: usize = get("cursor").and_then(|c| c.parse().ok()).unwrap_or(0);
            let slice: Vec<Value> = all.iter().skip(start).take(200).cloned().collect();
            let next = start + slice.len();
            let more = next < all.len();
            // like Slack, every page starts with the parent
            let mut page = slice;
            if start > 0 {
                page.insert(0, all[0].clone());
            }
            ok(json!({"messages": page, "has_more": more,
                "response_metadata": {"next_cursor": if more { next.to_string() } else { String::new() }}}))
        }
        // files shared from elsewhere: their links are not on Slack, however they look
        "files.info" => {
            let url = match get("file") {
                Some("F0BSLASH") => "https://files.example.net\\.slack.com/x.pdf",
                Some("F0USERINFO") => "https://files.slack.com@files.example.net/x.pdf",
                _ => "https://files.example.net/x.pdf",
            };
            ok(
                json!({"file": {"id": get("file"), "name": "x.pdf", "is_external": true,
                "url_private": url}}),
            )
        }
        "chat.postMessage" => ok(json!({"ts": "1795000000.000200", "channel": get("channel")})),
        "chat.update"
        | "chat.delete"
        | "reactions.add"
        | "pins.add"
        | "conversations.mark"
        | "conversations.setTopic"
        | "conversations.invite"
        | "conversations.archive" => ok(json!({})),
        "drafts.create" => ok(json!({"draft": {"id": "Dr1"}})),
        _ => json!({"ok": false, "error": "unknown_method"}),
    }
}

/// A fake Slack: every request is checked for the session and recorded.
fn server() -> (String, Arc<Mutex<Vec<Call>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let calls = Arc::new(Mutex::new(Vec::new()));
    let rec = calls.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let rec = rec.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                r.read_line(&mut first).unwrap();
                let mut len = 0usize;
                let mut cookie = String::new();
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                    let (k, v) = h.split_once(':').unwrap_or(("", ""));
                    match k.to_ascii_lowercase().as_str() {
                        "content-length" => len = v.trim().parse().unwrap(),
                        "cookie" => cookie = v.trim().to_string(),
                        _ => {}
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let p: Vec<(String, String)> =
                    url::form_urlencoded::parse(&body).into_owned().collect();
                let method = first
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("")
                    .trim_start_matches("/api/")
                    .to_string();
                let authed = p
                    .iter()
                    .any(|(k, v)| k == "token" && v == "xoxc-test-token")
                    && cookie.contains("d=xoxd-abc%2Fdef%3D")
                    && cookie.contains("d-s=123");
                let out = if authed {
                    answer(&method, &p)
                } else {
                    json!({"ok": false, "error": "invalid_auth"})
                };
                rec.lock().unwrap().push(Call { method, p });
                let out = out.to_string();
                let mut s = stream;
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{out}",
                    out.len()
                );
            });
        }
    });
    (base, calls)
}

struct Env {
    tmp: PathBuf,
    calls: Arc<Mutex<Vec<Call>>>,
}
impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.tmp);
    }
}

fn setup(name: &str) -> Env {
    let tmp = std::env::temp_dir().join(format!("slack-cli-it-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (base, calls) = server();
    make_profile(&tmp.join("config/Slack"), &base);
    Env { tmp, calls }
}

impl Env {
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_slack-cli"));
        c.args(args)
            .env_clear()
            .env("HOME", &self.tmp)
            .env("XDG_CONFIG_HOME", self.tmp.join("config"))
            .env("XDG_DATA_HOME", self.tmp.join("data"))
            .env("XDG_CACHE_HOME", self.tmp.join("cache"))
            .env("PATH", "/usr/bin:/bin")
            .env("TZ", "UTC");
        c
    }
    fn run(&self, args: &[&str]) -> (i32, String, String) {
        let o = self.cmd(args).output().unwrap();
        (
            o.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&o.stdout).into(),
            String::from_utf8_lossy(&o.stderr).into(),
        )
    }
    fn calls(&self, method: &str) -> Vec<Call> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.method == method)
            .cloned()
            .collect()
    }
}

#[test]
fn status_uses_the_token_and_the_decrypted_cookie() {
    let env = setup("status");
    let (code, out, err) = env.run(&["status"]);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains("signed in  Test Team (testteam.slack.com, T1) as me  [slack-desktop]"),
        "{out}"
    );
}

#[test]
fn read_pages_back_and_renders_mentions_and_links() {
    let env = setup("read");
    // "general" exactly wins over "general-vn"
    let (code, out, err) = env.run(&["read", "general", "-n", "250", "--json"]);
    assert_eq!(code, 0, "{err}");
    let v: Value = serde_json::from_str(&out).unwrap();
    let msgs = v["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 250);
    assert_eq!(msgs[249]["text"], "msg 449 @Thuy Hoang x (https://x.dev)");
    assert_eq!(msgs[249]["from"], "me");
    assert_eq!(v["hasMore"], true);
    assert_eq!(v["chat"]["name"], "#general");
    assert_eq!(
        env.calls("conversations.history").len(),
        2,
        "two pages of 200 and 50"
    );

    let (_, text, _) = env.run(&["read", "#general", "-n", "2"]);
    assert!(text.starts_with("#general  [Test Team]\n"), "{text}");
    assert!(
        text.contains("2026-09-21 21:41  Thuy Hoang: msg 448 @Thuy Hoang x (https://x.dev)"),
        "{text}"
    );
    assert!(
        text.contains("(older: --before 1790026880.000100)"),
        "{text}"
    );
}

#[test]
fn send_turns_names_into_mentions_and_escapes() {
    let env = setup("send");
    let (code, out, err) = env.run(&["send", "thuy", "@Lê Hoàng và @Lê: a < b & @here"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("sent to @Thuy Hoang [Test Team]"), "{out}");
    let c = &env.calls("chat.postMessage")[0];
    assert_eq!(c.get("channel"), Some("D0AAAA01"));
    assert_eq!(
        c.get("text"),
        Some("<@UME> và <@U3>: a &lt; b &amp; <!here>")
    );
}

#[test]
fn edit_last_and_react_through_a_link() {
    let env = setup("edit");
    let (code, _, err) = env.run(&["edit", "#general", "last", "fixed"]);
    assert_eq!(code, 0, "{err}");
    let c = &env.calls("chat.update")[0];
    assert_eq!(
        c.get("ts"),
        Some("1790026940.000100"),
        "msg 449 is the newest of mine"
    );
    assert_eq!(c.get("text"), Some("fixed"));

    let link = "https://testteam.slack.com/archives/C0AAAA01/p1790000060000100";
    let (code, out, err) = env.run(&["react", link, ":+1:", "eyes"]);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains("reacted :+1: :eyes: on 1790000060.000100 in #general"),
        "{out}"
    );
    let r = env.calls("reactions.add");
    assert_eq!(r.len(), 2);
    assert_eq!(r[0].get("name"), Some("+1"));
    assert_eq!(r[0].get("timestamp"), Some("1790000060.000100"));
}

#[test]
fn schedule_creates_a_draft_with_a_send_time_and_mention_blocks() {
    let env = setup("schedule");
    let (code, out, err) = env.run(&["schedule", "me", "2h", "nhắc @Thuy Hoang"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("scheduled for"), "{out}");
    let c = &env.calls("drafts.create")[0];
    let at: i64 = c.get("date_scheduled").unwrap().parse().unwrap();
    let now = chrono::Utc::now().timestamp();
    assert!((at - (now + 7200)).abs() < 10);
    let blocks: Value = serde_json::from_str(c.get("blocks").unwrap()).unwrap();
    assert_eq!(
        blocks[0]["elements"][0]["elements"],
        json!([{"type": "text", "text": "nhắc "}, {"type": "user", "user_id": "U2"}])
    );
    assert_eq!(
        c.get("destinations"),
        Some(r#"[{"channel_id":"D0AAAAME"}]"#)
    );
}

#[test]
fn api_errors_print_slacks_answer_and_fail() {
    let env = setup("api");
    let (code, out, _) = env.run(&["api", "nope.nothing", "a=1"]);
    assert_eq!(code, 1);
    assert!(out.contains("\"error\": \"unknown_method\""), "{out}");
}

#[test]
fn mcp_answers_over_stdio() {
    let env = setup("mcp");
    let mut child = env
        .cmd(&["mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut ask = |msg: Value| -> Value {
        writeln!(stdin, "{msg}").unwrap();
        if msg.get("id").is_none() {
            return Value::Null; // a notification: no answer
        }
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let init = ask(
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "slack-cli");
    ask(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let r = ask(
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "read", "arguments": {"chat": "#general", "limit": 3}}}),
    );
    let v = &r["result"]["structuredContent"];
    assert_eq!(v["messages"].as_array().unwrap().len(), 3, "{r}");
    let r = ask(
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "read", "arguments": {"chat": "#nowhere"}}}),
    );
    assert_eq!(r["result"]["isError"], true);
    assert!(
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("no chat"),
        "{r}"
    );
    drop(stdin);
    child.wait().unwrap();
}

#[test]
fn signed_out_profiles_say_so() {
    let env = setup("signedout");
    let db = rusqlite::Connection::open(env.tmp.join("config/Slack/Cookies")).unwrap();
    db.execute("delete from cookies", []).unwrap();
    drop(db);
    let (code, _, err) = env.run(&["chats"]);
    assert_eq!(code, 1);
    assert!(
        err.contains("not signed in to Slack") && err.contains("signed out (no session cookie)"),
        "{err}"
    );
}

#[test]
fn channel_management_and_delete() {
    let env = setup("channel");
    let (code, out, err) = env.run(&["channel", "topic", "#general", "Tuần này: release"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("set the topic of #general  C0AAAA01"), "{out}");
    assert_eq!(
        env.calls("conversations.setTopic")[0].get("topic"),
        Some("Tuần này: release")
    );

    let (code, _, err) = env.run(&["channel", "invite", "general", "thuy", "@le"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        env.calls("conversations.invite")[0].get("users"),
        Some("U2,U3")
    );

    let (code, _, err) = env.run(&["channel", "invite", "general", "nobody"]);
    assert_eq!(code, 1);
    assert!(err.contains("no one called \"nobody\""), "{err}");

    let (code, _, err) = env.run(&["delete", "general", "p1790000060000100"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        env.calls("chat.delete")[0].get("ts"),
        Some("1790000060.000100")
    );
}

#[test]
fn writing_needs_the_whole_name() {
    let env = setup("strict");
    // "lan" is part of "#plan-q4" and of "Lan Anh": a message must not go to either
    let (code, _, err) = env.run(&["send", "lan", "Gửi em file"]);
    assert_eq!(code, 1);
    assert!(
        err.contains("exactly \"lan\"") && err.contains("Lan Anh"),
        "{err}"
    );
    let (code, _, err) = env.run(&["send", "plan", "hi"]);
    assert_eq!(code, 1);
    assert!(err.contains("#plan-q4 (C0AAAA03)"), "{err}");
    let (code, _, err) = env.run(&["channel", "invite", "general", "an"]);
    assert_eq!(code, 1);
    assert!(err.contains("exactly \"an\""), "{err}");
    assert!(env.calls("chat.postMessage").is_empty());
    assert!(env.calls("conversations.invite").is_empty());
    let (code, _, err) = env.run(&["channel", "join", "release"]);
    assert_eq!(code, 1);
    assert!(err.contains("did you mean #release-notes"), "{err}");
    assert!(env.calls("conversations.join").is_empty());
    let (code, _, err) = env.run(&["channel", "join", "#release-notes"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        env.calls("conversations.join")[0].get("channel"),
        Some("C0AAAA09")
    );

    // the whole name, a handle or the channel's name is enough
    let (code, _, err) = env.run(&["send", "Lan Anh", "hi"]);
    assert_eq!(code, 0, "{err}");
    let (code, _, err) = env.run(&["send", "#plan-q4", "hi"]);
    assert_eq!(code, 0, "{err}");
    let sent: Vec<_> = env
        .calls("chat.postMessage")
        .iter()
        .map(|c| c.get("channel").unwrap_or("").to_string())
        .collect();
    assert_eq!(
        sent,
        ["D0AAAAME", "C0AAAA03"],
        "Lan Anh's DM is opened, then #plan-q4"
    );

    // reading still takes a unique part
    let (code, out, err) = env.run(&["read", "plan", "-n", "1"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with("#plan-q4"), "{out}");

    // a --thread that is not a ts or link is an error, not a message in the channel
    let (code, _, err) = env.run(&["send", "#general", "hi", "--thread", "nonsense"]);
    assert_eq!(code, 1);
    assert!(err.contains("--thread \"nonsense\""), "{err}");
    let (code, _, err) = env.run(&[
        "send",
        "#general",
        "in the thread",
        "--thread",
        "https://testteam.slack.com/archives/C0AAAA01/p1790000060000100",
    ]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        env.calls("chat.postMessage")
            .last()
            .unwrap()
            .get("thread_ts"),
        Some("1790000060.000100")
    );
}

#[test]
fn long_threads_show_and_edit_their_latest_replies() {
    let env = setup("thread");
    let (code, out, err) = env.run(&[
        "read",
        "general",
        "--thread",
        "1790000000.000100",
        "-n",
        "3",
    ]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains(": reply 0"), "the parent: {out}");
    assert!(
        out.contains(": reply 248") && out.contains(": reply 250"),
        "{out}"
    );
    assert!(!out.contains(": reply 247"), "{out}");
    assert_eq!(env.calls("conversations.replies").len(), 2);

    let (code, _, err) = env.run(&[
        "edit",
        "https://testteam.slack.com/archives/C0AAAA01?thread_ts=1790000000.000100",
        "last",
        "fixed",
    ]);
    assert_eq!(code, 0, "{err}");
    // my newest reply is 249, on the second page
    assert_eq!(
        env.calls("chat.update")[0].get("ts"),
        Some("1790014940.000100")
    );

    // the whole thread: every reply once, the parent once though each page repeats it
    for args in [["--all", ""], ["--since", "3000d"]] {
        let mut a = vec!["read", "general", "--thread", "1790000000.000100", args[0]];
        if !args[1].is_empty() {
            a.push(args[1]);
        }
        let (code, out, err) = env.run(&a);
        assert_eq!(code, 0, "{a:?}: {err}");
        assert_eq!(out.matches(": reply 0").count(), 1, "{out}");
        assert_eq!(out.matches(": reply ").count(), 251, "{a:?}");
    }

    // a --thread link to another chat is refused
    let (code, _, err) = env.run(&[
        "send",
        "#general",
        "hi",
        "--thread",
        "https://testteam.slack.com/archives/C0AAAA02/p1790000060000100",
    ]);
    assert_eq!(code, 1);
    assert!(err.contains("not in #general"), "{err}");
}

#[test]
fn the_session_never_goes_to_a_file_host_outside_slack() {
    let env = setup("download");
    let dir = env.tmp.join("dl");
    std::fs::create_dir_all(&dir).unwrap();
    for id in ["F0REMOTE", "F0BSLASH", "F0USERINFO"] {
        let (code, _, err) = env.run(&["download", id, "-o", dir.to_str().unwrap()]);
        assert_eq!(code, 1, "{id}");
        assert!(err.contains("not on Slack"), "{id}: {err}");
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
}
