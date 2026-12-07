//! An MCP server on stdio (JSON-RPC 2.0, one message per line). Each tool builds the same
//! argument list a person would type and runs the CLI's command in-process, returning its JSON.

use crate::{Cli, run_out};
use anyhow::{Result, bail};
use clap::Parser;
use serde_json::{Map, Value, json};
use std::io::{BufRead, Write};

#[derive(Clone, Copy)]
enum Kind {
    Str,
    Int,
    Bool,
    List,
}
use Kind::*;

/// A tool parameter: a positional argument (flag None) or a flag.
struct Param(&'static str, Kind, bool, Option<&'static str>, &'static str);

struct Tool {
    name: &'static str,
    cmd: &'static [&'static str],
    desc: &'static str,
    params: &'static [Param],
}

const CHAT: &str = "#channel, @person, a name (accents optional), \"me\" (own DM), an id, or a message link; tools that send or change something need the whole name or the id (find it with chats or people)";
const TS: &str = "message ts like 1790000000.000100, or \"last\" (your newest message there); leave out when chat is a message link";
const TEXT: &str = "message text; @Name of someone in the workspace becomes a mention";
const WHEN: &str = "30m, 2h, 1d, 14:30, \"tomorrow 9:00\" or \"2026-11-10 08:00\"";

macro_rules! msg_params {
    ($($extra:expr),*) => {
        &[Param("chat", Str, true, None, CHAT), Param("ts", Str, false, None, TS) $(, $extra)*]
    };
}

const TOOLS: &[Tool] = &[
    Tool {
        name: "status",
        cmd: &["status"],
        desc: "Signed-in Slack workspaces on this computer and whether each session works.",
        params: &[],
    },
    Tool {
        name: "chats",
        cmd: &["chats"],
        desc: "Channels, DMs and group DMs, latest activity first, with unread and mention counts.",
        params: &[
            Param("filter", Str, false, None, "part of a chat name"),
            Param("limit", Int, false, Some("-n"), "how many (default 30)"),
        ],
    },
    Tool {
        name: "unread",
        cmd: &["unread"],
        desc: "Every chat with unread messages (mentions first) and its last unread messages. Does not mark anything read.",
        params: &[],
    },
    Tool {
        name: "read",
        cmd: &["read"],
        desc: "Messages of a chat or a thread, oldest first. Top-level messages show reply counts; read a thread with `thread`.",
        params: &[
            Param("chat", Str, true, None, CHAT),
            Param("limit", Int, false, Some("-n"), "how many (default 20)"),
            Param(
                "before",
                Str,
                false,
                Some("--before"),
                "the page before this ts",
            ),
            Param(
                "since",
                Str,
                false,
                Some("--since"),
                "everything since: 7d, 12h, 2026-11-10",
            ),
            Param("all", Bool, false, Some("--all"), "the whole history"),
            Param("thread", Str, false, Some("--thread"), "a thread's root ts"),
        ],
    },
    Tool {
        name: "search",
        cmd: &["search"],
        desc: "Slack search over messages (supports in:#chan from:@name before:2026-11-01 has:link).",
        params: &[
            Param("query", Str, true, None, "search query"),
            Param("limit", Int, false, Some("-n"), "how many (default 20)"),
        ],
    },
    Tool {
        name: "mentions",
        cmd: &["mentions"],
        desc: "Recent messages that mention you, newest first.",
        params: &[Param(
            "limit",
            Int,
            false,
            Some("-n"),
            "how many (default 20)",
        )],
    },
    Tool {
        name: "threads",
        cmd: &["threads"],
        desc: "Threads you follow, with their latest replies and unread counts.",
        params: &[Param(
            "limit",
            Int,
            false,
            Some("-n"),
            "how many (default 20)",
        )],
    },
    Tool {
        name: "info",
        cmd: &["info"],
        desc: "A chat's details: kind, member count, topic, purpose, creator.",
        params: &[Param("chat", Str, true, None, CHAT)],
    },
    Tool {
        name: "members",
        cmd: &["members"],
        desc: "Members of a chat.",
        params: &[Param("chat", Str, true, None, CHAT)],
    },
    Tool {
        name: "people",
        cmd: &["people"],
        desc: "People in the workspace, optionally filtered by name.",
        params: &[Param("filter", Str, false, None, "part of a name")],
    },
    Tool {
        name: "profile",
        cmd: &["profile"],
        desc: "A person's profile, status and presence (default: you).",
        params: &[Param("who", Str, false, None, "a name, @handle or user id")],
    },
    Tool {
        name: "link",
        cmd: &["link"],
        desc: "The permalink of a message.",
        params: msg_params!(),
    },
    Tool {
        name: "download",
        cmd: &["download"],
        desc: "Save the files of a message to a directory; returns the saved paths.",
        params: msg_params!(Param(
            "dir",
            Str,
            false,
            Some("-o"),
            "directory to save into (default: current)"
        )),
    },
    Tool {
        name: "send",
        cmd: &["send"],
        desc: "Send a message to a chat as the user. Confirm the recipient and text with the user first.",
        params: &[
            Param("chat", Str, true, None, CHAT),
            Param("text", Str, true, None, TEXT),
            Param(
                "thread",
                Str,
                false,
                Some("--thread"),
                "reply in this thread (root ts)",
            ),
        ],
    },
    Tool {
        name: "reply",
        cmd: &["reply"],
        desc: "Reply in a message's thread as the user.",
        params: msg_params!(
            Param("text", Str, true, None, TEXT),
            Param(
                "broadcast",
                Bool,
                false,
                Some("--broadcast"),
                "also send to the channel"
            )
        ),
    },
    Tool {
        name: "send_file",
        cmd: &["send-file"],
        desc: "Upload local files to a chat, with an optional message.",
        params: &[
            Param("chat", Str, true, None, CHAT),
            Param("files", List, true, None, "local file paths"),
            Param("message", Str, false, Some("-m"), TEXT),
            Param("thread", Str, false, Some("--thread"), "thread root ts"),
        ],
    },
    Tool {
        name: "edit",
        cmd: &["edit"],
        desc: "Change the text of one of your messages.",
        params: msg_params!(Param("text", Str, true, None, "the new text")),
    },
    Tool {
        name: "delete",
        cmd: &["delete"],
        desc: "Delete one of your messages.",
        params: msg_params!(),
    },
    Tool {
        name: "react",
        cmd: &["react"],
        desc: "Add emoji reactions to a message.",
        params: msg_params!(Param(
            "emoji",
            List,
            true,
            None,
            "emoji names like +1, heart, :eyes:"
        )),
    },
    Tool {
        name: "unreact",
        cmd: &["unreact"],
        desc: "Remove your emoji reactions from a message.",
        params: msg_params!(Param("emoji", List, true, None, "emoji names")),
    },
    Tool {
        name: "pin",
        cmd: &["pin"],
        desc: "Pin a message in its chat.",
        params: msg_params!(),
    },
    Tool {
        name: "unpin",
        cmd: &["unpin"],
        desc: "Unpin a message.",
        params: msg_params!(),
    },
    Tool {
        name: "pins",
        cmd: &["pins"],
        desc: "Pinned messages of a chat.",
        params: &[Param("chat", Str, true, None, CHAT)],
    },
    Tool {
        name: "mark_read",
        cmd: &["mark-read"],
        desc: "Mark a chat read up to its newest message (or a ts).",
        params: &[
            Param("chat", Str, true, None, CHAT),
            Param("ts", Str, false, None, "read up to this ts"),
        ],
    },
    Tool {
        name: "schedule",
        cmd: &["schedule"],
        desc: "Schedule a message to be sent later.",
        params: &[
            Param("chat", Str, true, None, CHAT),
            Param("when", Str, true, None, WHEN),
            Param("text", Str, true, None, TEXT),
            Param("thread", Str, false, Some("--thread"), "thread root ts"),
        ],
    },
    Tool {
        name: "scheduled",
        cmd: &["scheduled"],
        desc: "Scheduled messages not sent yet.",
        params: &[],
    },
    Tool {
        name: "unschedule",
        cmd: &["unschedule"],
        desc: "Cancel a scheduled message by id.",
        params: &[Param("id", Str, true, None, "id from scheduled")],
    },
    Tool {
        name: "drafts",
        cmd: &["drafts"],
        desc: "Unsent drafts.",
        params: &[],
    },
    Tool {
        name: "draft",
        cmd: &["draft"],
        desc: "Save a draft in a chat (shows in Slack's composer and Drafts).",
        params: &[
            Param("chat", Str, true, None, CHAT),
            Param("text", Str, true, None, TEXT),
        ],
    },
    Tool {
        name: "delete_draft",
        cmd: &["delete-draft"],
        desc: "Delete a draft by id.",
        params: &[Param("id", Str, true, None, "id from drafts")],
    },
    Tool {
        name: "set_status",
        cmd: &["set-status"],
        desc: "Set the user's Slack status.",
        params: &[
            Param("text", Str, true, None, "status text"),
            Param(
                "emoji",
                Str,
                false,
                Some("--emoji"),
                "emoji like :palm_tree:",
            ),
            Param("until", Str, false, Some("--until"), WHEN),
        ],
    },
    Tool {
        name: "clear_status",
        cmd: &["clear-status"],
        desc: "Clear the user's Slack status.",
        params: &[],
    },
    Tool {
        name: "presence",
        cmd: &["presence"],
        desc: "The user's presence, or set it to auto or away.",
        params: &[Param("set", Str, false, None, "auto or away")],
    },
    Tool {
        name: "dnd",
        cmd: &["dnd"],
        desc: "Notification pause: info, on (with minutes like 30m, 2h) or off.",
        params: &[
            Param("action", Str, false, None, "info, on or off"),
            Param("minutes", Str, false, None, "with on: 30m, 2h, ..."),
        ],
    },
    Tool {
        name: "later",
        cmd: &["later"],
        desc: "Saved-for-later items: list, or add / done / undone / remove a message.",
        params: &[
            Param("due", Str, false, Some("--due"), "with add: due time"),
            Param("all", Bool, false, Some("--all"), "with list: include done"),
            Param(
                "action",
                Str,
                true,
                None,
                "list, add, done, undone or remove",
            ),
            Param("chat", Str, false, None, CHAT),
            Param("ts", Str, false, None, TS),
        ],
    },
    Tool {
        name: "remind",
        cmd: &["remind"],
        desc: "Reminders: list; add <when> <text>; done <id>; delete <id>.",
        params: &[
            Param("action", Str, true, None, "list, add, done or delete"),
            Param(
                "args",
                List,
                false,
                None,
                "add: [when, text]; done/delete: [id]",
            ),
        ],
    },
    Tool {
        name: "dm",
        cmd: &["dm"],
        desc: "Open a DM with one person or a group DM with several; optionally send a message.",
        params: &[
            Param("message", Str, false, Some("-m"), TEXT),
            Param("people", List, true, None, "names, @handles or user ids"),
        ],
    },
    Tool {
        name: "channel",
        cmd: &["channel"],
        desc: "Manage channels: create <name>, join, leave, archive, unarchive, rename <chat> <name>, topic|purpose <chat> <text>, invite|kick <chat> <people...>.",
        params: &[
            Param(
                "private",
                Bool,
                false,
                Some("--private"),
                "with create: a private channel",
            ),
            Param(
                "action",
                Str,
                true,
                None,
                "create, join, leave, archive, unarchive, rename, topic, purpose, invite, kick",
            ),
            Param(
                "args",
                List,
                true,
                None,
                "the action's arguments, e.g. [\"#chan\", \"new topic\"]",
            ),
        ],
    },
    Tool {
        name: "api",
        cmd: &["api"],
        desc: "Call any Slack Web API method as the user; returns Slack's JSON.",
        params: &[
            Param("method", Str, true, None, "e.g. conversations.info"),
            Param("params", List, false, None, "key=value pairs"),
        ],
    },
];

fn schema(t: &Tool) -> Value {
    let mut props = Map::new();
    let mut required = Vec::new();
    for Param(name, kind, req, _, desc) in t.params {
        let ty = match kind {
            Str => json!({"type": "string", "description": desc}),
            Int => json!({"type": "integer", "description": desc}),
            Bool => json!({"type": "boolean", "description": desc}),
            List => json!({"type": "array", "items": {"type": "string"}, "description": desc}),
        };
        props.insert(name.to_string(), ty);
        if *req {
            required.push(json!(name));
        }
    }
    props.insert(
        "workspace".into(),
        json!({"type": "string", "description": "workspace name, domain or id; needed when signed in to several"}),
    );
    json!({"type": "object", "properties": props, "required": required})
}

/// The argument list for a tool call: flags first, then "--", then the positionals.
fn argv(t: &Tool, args: &Value) -> Result<Vec<String>> {
    let mut flags: Vec<String> = Vec::new();
    let mut pos: Vec<String> = Vec::new();
    if let Some(w) = args["workspace"].as_str() {
        flags.extend(["-w".into(), w.into()]);
    }
    for Param(name, kind, req, flag, _) in t.params {
        let v = &args[*name];
        if v.is_null() {
            if *req {
                bail!("missing \"{name}\"");
            }
            continue;
        }
        let values: Vec<String> = match kind {
            Bool => {
                if v.as_bool() == Some(true) {
                    flags.push(flag.unwrap_or("").into());
                }
                continue;
            }
            Int => vec![
                v.as_i64()
                    .map(|n| n.to_string())
                    .or_else(|| v.as_str().map(str::to_string))
                    .unwrap_or_default(),
            ],
            Str => vec![
                v.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| v.to_string()),
            ],
            List => match v {
                Value::Array(a) => a
                    .iter()
                    .map(|x| {
                        x.as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| x.to_string())
                    })
                    .collect(),
                Value::String(s) => vec![s.clone()],
                _ => bail!("\"{name}\" should be a list of strings"),
            },
        };
        match flag {
            Some(f) => {
                for x in values {
                    flags.extend([f.to_string(), x]);
                }
            }
            None => {
                if values.iter().any(|x| x == "-") {
                    bail!("\"{name}\": \"-\" (stdin) is not available here");
                }
                pos.extend(values);
            }
        }
    }
    let mut out = vec!["slack-cli".to_string()];
    out.extend(t.cmd.iter().map(|s| s.to_string()));
    out.extend(flags);
    out.push("--".into());
    out.extend(pos);
    Ok(out)
}

fn call_tool(name: &str, args: &Value) -> Value {
    let result = (|| -> Result<Value> {
        let Some(t) = TOOLS.iter().find(|t| t.name == name) else {
            bail!("unknown tool {name}")
        };
        let cli = Cli::try_parse_from(argv(t, args)?)
            .map_err(|e| anyhow::anyhow!("{}", e.to_string().trim()))?;
        Ok(run_out(&cli)?.json)
    })();
    match result {
        Ok(v) => {
            json!({"content": [{"type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default()}], "structuredContent": if v.is_object() { v.clone() } else { json!({"result": v}) }})
        }
        Err(e) => {
            let text = match e.downcast_ref::<crate::cmd::ApiFailure>() {
                Some(f) => f.to_string(),
                None => format!("{e:#}"),
            };
            json!({"content": [{"type": "text", "text": text}], "isError": true})
        }
    }
}

pub fn handle(msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg["method"].as_str().unwrap_or("");
    let result = match method {
        "initialize" => json!({
            "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "slack-cli", "version": env!("CARGO_PKG_VERSION")},
            "instructions": "Slack as the signed-in user, in every workspace signed in on this computer. Start with status. Reading never marks anything read. Before sending, editing or deleting, confirm the exact chat and text with the user.",
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": TOOLS.iter().map(|t| json!({
            "name": t.name, "description": t.desc, "inputSchema": schema(t),
        })).collect::<Vec<_>>()}),
        // a call without an id (a notification) would act with no one to tell
        "tools/call" if id.is_none() => return None,
        "tools/call" => call_tool(
            msg["params"]["name"].as_str().unwrap_or(""),
            &msg["params"]["arguments"],
        ),
        _ if id.is_none() => return None, // notifications
        _ => {
            return Some(
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("unknown method {method}")}}),
            );
        }
    };
    id.map(|id| json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

pub fn serve() -> Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle(&msg),
            Err(e) => Some(
                json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}}),
            ),
        };
        if let Some(r) = reply {
            writeln!(stdout, "{r}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_parses_into_a_command() {
        for t in TOOLS {
            let mut args = json!({});
            for Param(name, kind, req, _, _) in t.params {
                if *req {
                    args[*name] = match kind {
                        List => json!(["x"]),
                        Int => json!(1),
                        Bool => json!(true),
                        Str => json!(if *name == "action" { "list" } else { "x" }),
                    };
                }
            }
            let argv = argv(t, &args).unwrap();
            Cli::try_parse_from(&argv).unwrap_or_else(|e| panic!("{}: {argv:?}: {e}", t.name));
        }
    }

    #[test]
    fn text_that_looks_like_a_flag_stays_text() {
        let t = TOOLS.iter().find(|t| t.name == "send").unwrap();
        let argv = argv(
            t,
            &json!({"chat": "me", "text": "--all is fine", "thread": "1.2"}),
        )
        .unwrap();
        let cli = Cli::try_parse_from(&argv).unwrap();
        match cli.cmd {
            crate::Cmd::Send { text, thread, .. } => {
                assert_eq!(text, vec!["--all is fine"]);
                assert_eq!(thread.as_deref(), Some("1.2"));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn lists_tools_and_answers_initialize() {
        let init = handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}})).unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert!(
            handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).is_none()
        );
        let list = handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).unwrap();
        assert!(list["result"]["tools"].as_array().unwrap().len() > 30);
    }
}
