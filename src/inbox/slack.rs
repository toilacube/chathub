//! `slack-cli`: every Slack message of every workspace the user is signed in to, from
//! `slack-cli --json watch` (Slack's own real-time feed, as the user, with the desktop app's
//! session). Better than Slack's notifications: channel ids, whole messages, muted channels, the
//! user's own messages from other devices, and messages while Slack's window has focus. While it
//! cannot watch (not signed in, no network), it exits, the adapter is down and Slack falls back
//! to its desktop notifications.
//!
//! A chat id is `<workspace>/<channel id>`: slack-cli's `-w` takes the workspace's name, and the
//! channel id names the chat whatever it is called.

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use serde_json::Value;

use super::{
    Actions, Adapter, CLI_TIMEOUT, Caps, Chat, Event, Message, Open, Sink, Watcher, find_in_path,
    parse_iso_ms, run, run_send,
};

pub struct SlackCli {
    program: Option<PathBuf>,
    watcher: Option<Watcher>,
}

impl SlackCli {
    /// `program`: slack-cli's path, or None to look in PATH and ~/.local/bin (where Settings →
    /// Slack CLI links it).
    pub fn new(program: Option<PathBuf>) -> Self {
        SlackCli {
            program,
            watcher: None,
        }
    }
}

fn program(given: &Option<PathBuf>) -> Option<PathBuf> {
    given.clone().or_else(|| find_in_path("slack-cli"))
}

impl Adapter for SlackCli {
    fn name(&self) -> &'static str {
        "slack-cli"
    }
    fn covers(&self) -> &'static [&'static str] {
        &["slack"]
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
        Some(Arc::new(SlackActions {
            program: self.program.clone(),
        }))
    }
}

/// `slack-cli read` and `slack-cli send` on one channel of one workspace.
struct SlackActions {
    program: Option<PathBuf>,
}

impl SlackActions {
    fn command(&self, chat: &str) -> Result<(Command, String), String> {
        let (workspace, channel) = split(chat).ok_or("not a Slack chat id")?;
        let program = program(&self.program).ok_or("slack-cli is not installed")?;
        let mut cmd = Command::new(program);
        cmd.args(["-w", workspace]);
        Ok((cmd, channel.to_string()))
    }
}

impl Actions for SlackActions {
    fn history(&self, chat: &str, n: usize) -> Result<Vec<Message>, String> {
        let (mut cmd, channel) = self.command(chat)?;
        cmd.args(["--json", "read", &channel, "-n", &n.to_string()]);
        let out = run(cmd, None, CLI_TIMEOUT)?;
        let v: Value = serde_json::from_str(&out).map_err(|e| format!("slack-cli read: {e}"))?;
        Ok(read_messages(&v))
    }

    fn send(&self, chat: &str, text: &str) -> Result<(), String> {
        let (mut cmd, channel) = self.command(chat)?;
        // "-": the text from stdin, so it keeps its lines and nothing in it reads as an option.
        cmd.args(["send", &channel, "-"]);
        run_send(cmd, text, CLI_TIMEOUT)
    }
}

/// `<workspace>/<channel id>`: the workspace's name may hold a "/", a channel id never does.
fn split(chat: &str) -> Option<(&str, &str)> {
    chat.rsplit_once('/')
        .filter(|(w, c)| !w.is_empty() && !c.is_empty())
}

/// One line of `slack-cli --json watch`: a message, its workspace and chat.
pub fn message(v: &Value) -> Option<Message> {
    let workspace = v["workspace"].as_str()?;
    let chat = &v["chat"];
    let channel = chat["id"].as_str()?;
    one(
        v,
        workspace,
        channel,
        chat["name"].as_str().unwrap_or(channel),
    )
}

/// What `slack-cli --json read` prints: the workspace, the chat, its messages oldest first.
pub fn read_messages(v: &Value) -> Vec<Message> {
    let Some(workspace) = v["workspace"].as_str() else {
        return Vec::new();
    };
    let chat = &v["chat"];
    let Some(channel) = chat["id"].as_str() else {
        return Vec::new();
    };
    let name = chat["name"].as_str().unwrap_or(channel);
    v["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| one(m, workspace, channel, name))
        .collect()
}

fn one(v: &Value, workspace: &str, channel: &str, name: &str) -> Option<Message> {
    let ts = v["ts"].as_str().filter(|t| !t.is_empty())?;
    let outgoing = v["from"] == "me";
    let sender = if outgoing {
        None
    } else {
        v["fromName"]
            .as_str()
            .filter(|n| !n.is_empty())
            .or(v["from"].as_str())
            .map(str::to_string)
    };
    Some(Message {
        service: "slack".into(),
        adapter: "slack-cli",
        // The same ts in the watch and in a read: one message.
        key: format!("{workspace}/{channel}/{ts}"),
        at_ms: v["time"]
            .as_str()
            .and_then(parse_iso_ms)
            .unwrap_or_else(crate::model::now_ms),
        chat: Chat {
            id: Some(format!("{workspace}/{channel}")),
            name: name.to_string(),
        },
        sender,
        text: describe(v),
        outgoing,
        open: Open::Service,
    })
}

/// The text, with files as "[file: a.png]" and a thread reply marked as one.
fn describe(v: &Value) -> String {
    let mut body = v["text"].as_str().unwrap_or_default().to_string();
    for f in v["files"].as_array().into_iter().flatten() {
        let name = f["name"].as_str().unwrap_or("file");
        if !body.is_empty() {
            body.push('\n');
        }
        body += &format!("[file: {name}]");
    }
    let thread = v["threadTs"].as_str();
    if thread.is_some() && thread != v["ts"].as_str() {
        body = format!("↳ {body}");
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_watch_and_read_output() {
        let v: Value = serde_json::from_str(
            r##"{"ts":"1796612645.000100","time":"2026-12-07T03:04:05.000Z","from":"U9",
                "fromName":"Bình","text":"deploy xong","workspace":"dsAI",
                "chat":{"id":"C42","name":"#dev"},"files":[{"name":"log.txt"}]}"##,
        )
        .unwrap();
        let m = message(&v).unwrap();
        assert_eq!(m.key, "dsAI/C42/1796612645.000100");
        assert_eq!(
            m.chat,
            Chat {
                id: Some("dsAI/C42".into()),
                name: "#dev".into()
            }
        );
        assert_eq!(m.sender.as_deref(), Some("Bình"));
        assert_eq!(m.text, "deploy xong\n[file: log.txt]");
        assert_eq!(m.at_ms, 1_796_612_645_000);
        assert!(!m.outgoing);

        // A read: the same message from it has the same key, so it is not shown twice.
        let v: Value = serde_json::from_str(
            r##"{"workspace":"dsAI","chat":{"id":"C42","name":"#dev","kind":"channel"},
                "hasMore":false,"thread":null,"messages":[
                 {"ts":"1796612645.000100","time":"2026-12-07T03:04:05.000Z","from":"U9",
                  "fromName":"Bình","text":"deploy xong"},
                 {"ts":"1796612700.000200","time":"2026-12-07T03:05:00.000Z","from":"me",
                  "fromName":"me","text":"ok","threadTs":"1796612645.000100"}]}"##,
        )
        .unwrap();
        let ms = read_messages(&v);
        assert_eq!(ms.len(), 2);
        assert_eq!(ms[0].key, m.key);
        assert!(ms[1].outgoing && ms[1].sender.is_none());
        assert_eq!(ms[1].text, "↳ ok");
    }

    #[test]
    fn a_chat_id_names_the_workspace_and_the_channel() {
        assert_eq!(split("dsAI/C42"), Some(("dsAI", "C42")));
        assert_eq!(split("A/B team/D7"), Some(("A/B team", "D7")));
        assert_eq!(split("C42"), None);
        assert_eq!(split("dsAI/"), None);
    }
}
