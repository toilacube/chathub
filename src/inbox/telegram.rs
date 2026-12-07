//! `telegram-cli` (in this repository, through TDLib): every Telegram message of the user's
//! account, from `telegram-cli --json watch`, with chat ids, whole messages and the user's own
//! from other devices; history and replies through `telegram-cli read` and `send`. telegram-cli
//! is a Telegram session of its own, signed in once with `telegram-cli login`. While it cannot
//! watch (not set up, not signed in, TDLib missing), it exits, the adapter is down and Telegram
//! falls back to its desktop notifications.
//!
//! A chat id is TDLib's (negative for groups and channels); a message's key is
//! `<chat id>/<message id>`, the same in the watch and in a read.

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use super::{
    Actions, Adapter, Caps, Chat, Event, Message, Open, Sink, Watcher, find_in_path, parse_iso_ms,
    run, run_send,
};

/// How long a `read` or `send` may take. Chathub gives telegram-cli a chat's id, so it is a
/// `getChat` (usually cached), then a few history pages or a send and Telegram taking it, each
/// given up to 20 s in telegram-cli.
const TIMEOUT: Duration = Duration::from_secs(75);

pub struct TelegramCli {
    program: Option<PathBuf>,
    watcher: Option<Watcher>,
}

impl TelegramCli {
    /// `program`: telegram-cli's path, or None to look in PATH and ~/.local/bin.
    pub fn new(program: Option<PathBuf>) -> Self {
        TelegramCli {
            program,
            watcher: None,
        }
    }
}

fn program(given: &Option<PathBuf>) -> Option<PathBuf> {
    given.clone().or_else(|| find_in_path("telegram-cli"))
}

impl Adapter for TelegramCli {
    fn name(&self) -> &'static str {
        "telegram-cli"
    }
    fn covers(&self) -> &'static [&'static str] {
        &["telegram"]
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
        let given = self.program.clone();
        self.watcher = Some(Watcher::start(
            self.name(),
            sink,
            move || {
                let mut cmd = Command::new(program(&given)?);
                cmd.args(["--json", "watch"]);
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
        Some(Arc::new(TelegramActions {
            program: self.program.clone(),
        }))
    }
}

struct TelegramActions {
    program: Option<PathBuf>,
}

impl TelegramActions {
    fn command(&self) -> Result<Command, String> {
        Ok(Command::new(
            program(&self.program).ok_or("telegram-cli is not installed")?,
        ))
    }
}

impl Actions for TelegramActions {
    fn history(&self, chat: &str, n: usize) -> Result<Vec<Message>, String> {
        let mut cmd = self.command()?;
        // "--": a group's id starts with "-".
        cmd.args(["--json", "read", "-n", &n.to_string(), "--", chat]);
        let out = run(cmd, None, TIMEOUT)?;
        let v: Value = serde_json::from_str(&out).map_err(|e| format!("telegram-cli read: {e}"))?;
        Ok(read_messages(&v))
    }

    fn send(&self, chat: &str, text: &str) -> Result<(), String> {
        let mut cmd = self.command()?;
        // "-": the text from stdin, so it keeps its lines and nothing in it reads as an option.
        cmd.args(["send", "--", chat, "-"]);
        run_send(cmd, text, TIMEOUT)
    }
}

/// One line of `telegram-cli --json watch`: a message and its chat.
pub fn message(v: &Value) -> Option<Message> {
    let chat = &v["chat"];
    one(v, chat["id"].as_str()?, chat["name"].as_str().unwrap_or(""))
}

/// What `telegram-cli --json read` prints: the chat, its messages oldest first.
pub fn read_messages(v: &Value) -> Vec<Message> {
    let chat = &v["chat"];
    let Some(id) = chat["id"].as_str() else {
        return Vec::new();
    };
    let name = chat["name"].as_str().unwrap_or("");
    v["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| one(m, id, name))
        .collect()
}

fn one(v: &Value, chat: &str, name: &str) -> Option<Message> {
    let id = v["id"].as_str().filter(|t| !t.is_empty())?;
    let outgoing = v["from"] == "me";
    let sender = if outgoing {
        None
    } else {
        v["fromName"]
            .as_str()
            .filter(|n| !n.is_empty())
            .map(str::to_string)
    };
    Some(Message {
        service: "telegram".into(),
        adapter: "telegram-cli",
        key: format!("{chat}/{id}"),
        at_ms: v["time"]
            .as_str()
            .and_then(parse_iso_ms)
            .unwrap_or_else(crate::model::now_ms),
        chat: Chat {
            id: Some(chat.to_string()),
            name: if name.is_empty() { chat } else { name }.to_string(),
        },
        sender,
        text: v["text"].as_str().unwrap_or_default().to_string(),
        outgoing,
        open: Open::Service,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_watch_and_read_output() {
        let v: Value = serde_json::from_str(
            r#"{"id":"1048576","time":"2026-12-07T03:04:05.000Z","from":"77","fromName":"Bình",
                "text":"deploy xong & chạy rồi",
                "chat":{"id":"-1001234","name":"Nhóm Dev","kind":"group"}}"#,
        )
        .unwrap();
        let m = message(&v).unwrap();
        assert_eq!(m.key, "-1001234/1048576");
        assert_eq!(
            m.chat,
            Chat {
                id: Some("-1001234".into()),
                name: "Nhóm Dev".into()
            }
        );
        assert_eq!(m.sender.as_deref(), Some("Bình"));
        assert_eq!(m.at_ms, 1_796_612_645_000);
        assert!(!m.outgoing);

        // The same message in a read has the same key: shown once.
        let v: Value = serde_json::from_str(
            r#"{"chat":{"id":"-1001234","name":"Nhóm Dev","kind":"group"},"hasMore":true,
                "messages":[
                 {"id":"1048576","time":"2026-12-07T03:04:05.000Z","from":"77",
                  "fromName":"Bình","text":"deploy xong & chạy rồi"},
                 {"id":"2097152","time":"2026-12-07T03:05:00.000Z","from":"me",
                  "fromName":"Lê","text":"ok"}]}"#,
        )
        .unwrap();
        let ms = read_messages(&v);
        assert_eq!(ms.len(), 2);
        assert_eq!(ms[0].key, m.key);
        assert!(ms[1].outgoing && ms[1].sender.is_none());
        assert!(read_messages(&serde_json::json!({"messages": []})).is_empty());
    }
}
