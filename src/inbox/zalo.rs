//! `zalo-cli`: every Zalo message, from `zalo-cli watch --json` talking to the Zalo in Chathub.
//! Better than Zalo's notifications: chat ids, whole messages, the user's own messages from the
//! phone, and messages while Zalo's window has focus. It never starts Zalo (ZALO_AUTOSTART=0):
//! while Zalo is off, zalo-cli exits, the adapter is down and Zalo falls back to its desktop
//! notifications.

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use serde_json::Value;

use super::{
    Actions, Adapter, CLI_TIMEOUT, Caps, Chat, Event, Message, Open, Sink, Watcher, find_in_path,
    parse_iso_ms, run,
};

pub struct ZaloCli {
    program: Option<PathBuf>,
    watcher: Option<Watcher>,
}

impl ZaloCli {
    /// `program`: zalo-cli's path (as Settings → Zalo CLI found it), or None to look in PATH.
    pub fn new(program: Option<PathBuf>) -> Self {
        ZaloCli {
            program,
            watcher: None,
        }
    }
}

impl Adapter for ZaloCli {
    fn name(&self) -> &'static str {
        "zalo-cli"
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
            full_text: true,
            every_message: true,
            history: true,
            reply: true,
            open_chat: false,
        }
    }
    fn start(&mut self, sink: Sink) {
        let program = self.program.clone();
        self.watcher = Some(Watcher::start(
            self.name(),
            sink,
            move || {
                let program = program.clone().or_else(|| find_in_path("zalo-cli"))?;
                let mut cmd = Command::new(program);
                cmd.args(["watch", "--json"])
                    .env("ZALO_AUTOSTART", "0")
                    .env("ZALO_CHATHUB", "0");
                Some(cmd)
            },
            |line, sink| {
                if let Some(m) = serde_json::from_str::<Value>(line)
                    .ok()
                    .and_then(|v| message(&v))
                {
                    sink(Event::Message(m));
                }
            },
        ));
    }
    fn stop(&mut self) {
        if let Some(w) = self.watcher.take() {
            w.stop();
        }
    }
    fn actions(&self) -> Option<Arc<dyn Actions>> {
        Some(Arc::new(ZaloActions {
            program: self.program.clone(),
        }))
    }
}

/// `zalo-cli read` and `zalo-cli send`, on a chat by its id. Like the watch, they never start
/// Zalo: with Zalo off they fail and say so.
struct ZaloActions {
    program: Option<PathBuf>,
}

impl ZaloActions {
    fn command(&self) -> Result<Command, String> {
        let program = self
            .program
            .clone()
            .or_else(|| find_in_path("zalo-cli"))
            .ok_or("zalo-cli is not installed")?;
        let mut cmd = Command::new(program);
        cmd.env("ZALO_AUTOSTART", "0").env("ZALO_CHATHUB", "0");
        Ok(cmd)
    }
}

impl Actions for ZaloActions {
    fn history(&self, chat: &str, n: usize) -> Result<Vec<Message>, String> {
        let mut cmd = self.command()?;
        cmd.args(["read", chat, "-n", &n.to_string(), "--json"]);
        let out = run(cmd, None, CLI_TIMEOUT)?;
        let v: Value = serde_json::from_str(&out).map_err(|e| format!("zalo-cli read: {e}"))?;
        Ok(read_messages(&v))
    }

    fn send(&self, chat: &str, text: &str) -> Result<(), String> {
        let mut cmd = self.command()?;
        // "-": the text from stdin, so it keeps its lines and nothing in it reads as an option.
        cmd.args(["send", chat, "-"]);
        run(cmd, Some(text), CLI_TIMEOUT).map(|_| ())
    }
}

/// What `zalo-cli read --json` prints: the conversation, then its messages oldest first.
pub fn read_messages(v: &Value) -> Vec<Message> {
    let conv = &v["conversation"];
    v["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let mut m = m.clone();
            m["conversation"] = conv.clone();
            message(&m)
        })
        .collect()
}

/// One line of `zalo-cli watch --json`.
pub fn message(v: &Value) -> Option<Message> {
    let conv = &v["conversation"];
    let key = v["cliMsgId"]
        .as_str()
        .or(v["id"].as_str())
        .map(str::to_string)
        .or_else(|| v["id"].as_u64().map(|n| n.to_string()))?;
    let outgoing = v["from"] == "me";
    let sender = if outgoing {
        None
    } else {
        v["fromName"]
            .as_str()
            .or(v["from"].as_str())
            .map(str::to_string)
    };
    Some(Message {
        service: "zalo".into(),
        adapter: "zalo-cli",
        key,
        at_ms: v["time"]
            .as_str()
            .and_then(parse_iso_ms)
            .unwrap_or_else(crate::model::now_ms),
        chat: Chat {
            id: conv["id"].as_str().map(str::to_string),
            name: conv["name"].as_str().unwrap_or_default().to_string(),
        },
        sender,
        text: describe(v),
        outgoing,
        open: Open::Service,
    })
}

/// The text of a message, as zalo-cli prints it: photos, files and stickers as "[photo: a.jpg]".
fn describe(v: &Value) -> String {
    let text = v["text"].as_str().unwrap_or_default();
    let kind = v["type"].as_str().unwrap_or("text");
    let mut body = text.to_string();
    if kind != "text" {
        let label = match v["fileName"].as_str() {
            Some(f) => format!("{kind}: {f}"),
            None => kind.to_string(),
        };
        body = format!("[{label}]");
        if !text.is_empty() && Some(text) != v["fileName"].as_str() {
            body += &format!(" {text}");
        }
    }
    if let Some(q) = v["quote"]["text"].as_str() {
        body = format!("> {q}\n{body}");
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_watch_lines() {
        let v: Value = serde_json::from_str(
            r#"{"id":"7001","cliMsgId":"c1","conversation":{"id":"g42","name":"Nhóm Dev"},
                "from":"u9","fromName":"Bình","time":"2026-12-07T03:04:05.000Z","type":"text",
                "text":"deploy xong","quote":{"text":"deploy chưa?"}}"#,
        )
        .unwrap();
        let m = message(&v).unwrap();
        assert_eq!(m.key, "c1");
        assert_eq!(
            m.chat,
            Chat {
                id: Some("g42".into()),
                name: "Nhóm Dev".into()
            }
        );
        assert_eq!(m.sender.as_deref(), Some("Bình"));
        assert_eq!(m.text, "> deploy chưa?\ndeploy xong");
        assert_eq!(m.at_ms, 1_796_612_645_000);
        assert!(!m.outgoing);

        let v: Value = serde_json::from_str(
            r#"{"id":"7002","conversation":{"id":"me","name":"My Documents"},"from":"me",
                "time":"2026-12-07T03:05:00Z","type":"photo","fileName":"a.jpg","text":"a.jpg"}"#,
        )
        .unwrap();
        let m = message(&v).unwrap();
        assert_eq!(
            (m.key.as_str(), m.text.as_str()),
            ("7002", "[photo: a.jpg]")
        );
        assert!(m.outgoing && m.sender.is_none());
    }

    #[test]
    fn reads_a_chat_read_back() {
        let v: Value = serde_json::from_str(
            r#"{"conversation":{"id":"g42","name":"Nhóm Dev","isGroup":true},"hasMore":true,
                "messages":[
                 {"id":"7001","cliMsgId":"c1","time":"2026-12-07T03:04:05.000Z","from":"u9",
                  "fromName":"Bình","type":"text","text":"deploy xong"},
                 {"id":"7003","time":"2026-12-07T03:06:00.000Z","from":"me","type":"text",
                  "text":"ok"}]}"#,
        )
        .unwrap();
        let ms = read_messages(&v);
        assert_eq!(ms.len(), 2);
        // The key a watch line of the same message has: shown once.
        assert_eq!(ms[0].key, "c1");
        assert_eq!(ms[0].chat.id.as_deref(), Some("g42"));
        assert_eq!(ms[0].chat.name, "Nhóm Dev");
        assert_eq!(ms[0].sender.as_deref(), Some("Bình"));
        assert!(ms[1].outgoing && ms[1].key == "7003");
        assert!(read_messages(&serde_json::json!({"error": "x"})).is_empty());
    }
}
