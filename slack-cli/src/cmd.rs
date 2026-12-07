//! The commands. Each returns both its JSON result and the text the terminal shows, so the CLI,
//! `--json` and the MCP server all run the same code.

use crate::slack::{ApiError, ChatRef, Conv, P, Slack, open_workspaces};
use crate::text::{
    fold, local_time, normalize_ts, parse_future, parse_minutes, parse_since, ts_to_iso, when,
};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::fmt::Write;
use std::io::Read;
use std::path::{Path, PathBuf};

pub struct Ctx {
    pub workspace: Option<String>,
    /// The command changes something (sends, edits, invites...): chats and people must be
    /// named exactly, not by a unique part of a name.
    pub strict: bool,
}

pub struct Out {
    pub json: Value,
    pub text: String,
}

impl Out {
    fn new(json: Value, text: impl Into<String>) -> Result<Out> {
        Ok(Out {
            json,
            text: text.into(),
        })
    }
}

// ---- shared helpers ----

pub fn line(m: &Value, indent: &str) -> String {
    let s = |k: &str| m[k].as_str().unwrap_or("");
    let mut body = s("text").to_string();
    if let Some(files) = m["files"].as_array() {
        let f: Vec<String> = files
            .iter()
            .map(|f| {
                format!(
                    "[file: {}] {}",
                    f["name"].as_str().unwrap_or(""),
                    f["url"].as_str().unwrap_or("")
                )
            })
            .collect();
        if !body.is_empty() {
            body.push(' ');
        }
        body.push_str(&f.join(" "));
    }
    if body.is_empty()
        && let Some(st) = m["subtype"].as_str()
    {
        body = format!("[{st}]");
    }
    let mut extra = Vec::new();
    if let Some(n) = m["replies"].as_u64() {
        extra.push(format!("{n} replies, --thread {}", s("ts")));
    }
    if m["edited"].as_bool() == Some(true) {
        extra.push("edited".into());
    }
    if let Some(r) = m["reactions"].as_array() {
        extra.push(
            r.iter()
                .filter_map(|x| x.as_str())
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    let text = body.replace('\n', &format!("\n{indent}                    "));
    let from = if s("fromName").is_empty() {
        s("from")
    } else {
        s("fromName")
    };
    let extra = if extra.is_empty() {
        String::new()
    } else {
        format!("  ({})", extra.join("; "))
    };
    format!(
        "{indent}{}  {from}: {text}{extra}",
        when(m["time"].as_str())
    )
}

fn chat_json(c: &Conv) -> Value {
    serde_json::to_value(c).unwrap_or(Value::Null)
}

/// Find a chat; without -w, in every workspace (it must be in exactly one).
pub fn find_chat(ctx: &Ctx, query: &str) -> Result<(Slack, ChatRef)> {
    let list = open_workspaces(ctx.workspace.as_deref())?;
    let host = regex::Regex::new(r"https?://([^/]+)/")
        .unwrap()
        .captures(query)
        .map(|c| c[1].to_string());
    let names: Vec<String> = list.iter().map(|s| s.team_name().to_string()).collect();
    let mut found = Vec::new();
    let mut errors = Vec::new();
    for s in list {
        // a link names its workspace
        if let Some(h) = &host
            && s.api_base.split_once("://").map(|(_, b)| b) != Some(h.as_str())
            && *h != format!("{}.slack.com", s.ws.domain)
        {
            continue;
        }
        match s.resolve(query, ctx.strict) {
            Ok(c) => found.push((s, c)),
            Err(e) => errors.push(e),
        }
    }
    match found.len() {
        1 => Ok(found.pop().unwrap()),
        0 => {
            if errors.len() == 1 {
                return Err(errors.pop().unwrap());
            }
            let several: Vec<String> = errors
                .iter()
                .map(|e| e.to_string())
                .filter(|e| e.contains("several") || e.contains("exactly"))
                .collect();
            if several.is_empty() {
                bail!("no chat \"{query}\" in {}", names.join(", "))
            }
            bail!("no single chat \"{query}\":\n  {}", several.join("\n  "))
        }
        _ => bail!(
            "\"{query}\" is in several workspaces ({}); add -w <workspace>",
            found
                .iter()
                .map(|(s, c)| format!("{}: {}", s.team_name(), c.conv.name))
                .collect::<Vec<_>>()
                .join("; ")
        ),
    }
}

/// `--thread`: a ts, or a message link (its thread, or the message itself). Anything else
/// is an error, so a reply never lands in the channel by mistake, and so is a link to another
/// chat. Without it, the thread of the chat's own link, if any.
fn thread_arg(t: Option<&str>, chat: &ChatRef) -> Result<Option<String>> {
    let Some(t) = t else {
        return Ok(chat.thread_ts.clone());
    };
    if let Some(ts) = normalize_ts(t) {
        return Ok(Some(ts));
    }
    let chan = regex::Regex::new(r"/archives/([CDG][A-Z0-9]+)").unwrap();
    if let Some(c) = chan.captures(t)
        && c[1] != chat.conv.id
    {
        bail!(
            "--thread \"{t}\" is a message in {}, not in {}",
            &c[1],
            chat.conv.name
        );
    }
    let param = regex::Regex::new(r"[?&]thread_ts=(\d+\.\d+)").unwrap();
    let link = regex::Regex::new(r"/archives/[CDG][A-Z0-9]+/p(\d{16})").unwrap();
    param
        .captures(t)
        .map(|c| c[1].to_string())
        .or_else(|| link.captures(t).and_then(|c| normalize_ts(&c[1])))
        .map(Some)
        .ok_or_else(|| anyhow!("--thread \"{t}\" is not a message ts or link"))
}

/// The one workspace a command acts in: -w, or the only one signed in.
pub fn single(ctx: &Ctx) -> Result<Slack> {
    let mut list = open_workspaces(ctx.workspace.as_deref())?;
    if list.len() > 1 {
        bail!(
            "signed in to several workspaces; add -w <{}>",
            list.iter()
                .map(|s| s.ws.domain.clone())
                .collect::<Vec<_>>()
                .join("|")
        );
    }
    Ok(list.remove(0))
}

/// `<chat> <ts>` or a message link; "last" is your newest message there.
pub fn find_message(ctx: &Ctx, args: &[String]) -> Result<(Slack, ChatRef, String, Vec<String>)> {
    let Some(chat) = args.first() else {
        bail!("which message? give <chat> <ts> or a message link")
    };
    let (s, c) = find_chat(ctx, chat)?;
    if let Some(ts) = c.message_ts.clone() {
        return Ok((s, c, ts, args[1..].to_vec()));
    }
    let Some(t) = args.get(1) else {
        bail!(
            "which message in {}? add its ts (or \"last\"), or give its link",
            c.conv.name
        )
    };
    let ts = if t == "last" {
        s.my_last_message(&c.conv.id, c.thread_ts.as_deref())?
    } else {
        normalize_ts(t).ok_or_else(|| {
            anyhow!("\"{t}\" is not a message ts (like 1790000000.000100) or \"last\"")
        })?
    };
    Ok((s, c, ts, args[2..].to_vec()))
}

/// Words joined; "-" reads the text from stdin.
pub fn text_arg(words: &[String]) -> Result<String> {
    let text = words.join(" ");
    let text = if text == "-" {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        buf.strip_suffix('\n').unwrap_or(&buf).to_string()
    } else {
        text
    };
    if text.trim().is_empty() {
        bail!("nothing to send");
    }
    Ok(text)
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

// ---- workspaces ----

pub fn status() -> Result<Out> {
    let sources = crate::session::sources();
    let (ws, problems) = crate::session::workspaces();
    let mut rows = Vec::new();
    let mut text = String::new();
    if sources.is_empty() {
        text.push_str("No Slack sign-in on this computer. Run: slack-cli login\n");
    }
    for w in ws {
        let s = Slack::new(w.clone());
        let row = match s.call("auth.test", P::new()) {
            Ok(a) => {
                let user = a["user"].as_str().unwrap_or("");
                writeln!(
                    text,
                    "signed in  {} ({}.slack.com, {}) as {user}  [{}]",
                    w.name, w.domain, w.id, w.source
                )?;
                json!({"workspace": w.name, "domain": w.domain, "id": w.id, "user": user, "userId": a["user_id"], "source": w.source, "ok": true})
            }
            Err(e) => {
                writeln!(
                    text,
                    "NOT WORKING  {} ({}.slack.com, {}): {e}  [{}]",
                    w.name, w.domain, w.id, w.source
                )?;
                json!({"workspace": w.name, "domain": w.domain, "id": w.id, "source": w.source, "ok": false, "error": e.to_string()})
            }
        };
        rows.push(row);
    }
    for p in &problems {
        writeln!(text, "problem: {p}")?;
    }
    if !sources.is_empty() && rows.is_empty() {
        text.push_str("No workspace signed in. Run: slack-cli login\n");
    }
    Out::new(
        json!({
            "sources": sources.iter().map(|s| json!({"name": s.name, "dir": s.dir})).collect::<Vec<_>>(),
            "workspaces": rows,
            "problems": problems,
        }),
        text,
    )
}

// ---- reading ----

fn counts(s: &Slack) -> Value {
    s.call(
        "client.counts",
        P::new()
            .s("thread_counts_by_channel", true)
            .s("org_wide_aware", true),
    )
    .unwrap_or(json!({}))
}

fn count_rows(c: &Value) -> Vec<Value> {
    ["channels", "mpims", "ims"]
        .iter()
        .flat_map(|k| c[k].as_array().cloned().unwrap_or_default())
        .collect()
}

pub fn chats(ctx: &Ctx, filter: &str, n: Option<usize>) -> Result<Out> {
    let mut out: Vec<Value> = Vec::new();
    for s in open_workspaces(ctx.workspace.as_deref())? {
        let convs = s.conversations()?;
        let c = counts(&s);
        let by_id: std::collections::HashMap<String, Value> = count_rows(&c)
            .into_iter()
            .map(|x| (x["id"].as_str().unwrap_or("").to_string(), x))
            .collect();
        for v in convs {
            if !filter.is_empty() && !fold(&v.name).contains(&fold(filter)) {
                continue;
            }
            let k = by_id.get(&v.id).cloned().unwrap_or(json!({}));
            let latest = k["latest"]
                .as_str()
                .filter(|l| l.parse::<f64>().unwrap_or(0.0) > 0.0)
                .and_then(ts_to_iso);
            let mut row = chat_json(&v);
            row["workspace"] = json!(s.team_name());
            row["latest"] = json!(latest);
            row["unread"] = json!(k["has_unreads"].as_bool().unwrap_or(false));
            row["mentions"] = json!(k["mention_count"].as_u64().unwrap_or(0));
            out.push(row);
        }
    }
    out.sort_by(|a, b| {
        b["latest"]
            .as_str()
            .unwrap_or("")
            .cmp(a["latest"].as_str().unwrap_or(""))
    });
    let n = n.unwrap_or(if filter.is_empty() { 30 } else { 1000 });
    let total = out.len();
    let multi = out
        .iter()
        .map(|x| x["workspace"].as_str())
        .collect::<std::collections::HashSet<_>>()
        .len()
        > 1;
    out.truncate(n);
    let mut text = String::new();
    for x in &out {
        let mark = match (
            x["unread"].as_bool() == Some(true),
            x["mentions"].as_u64().unwrap_or(0),
        ) {
            (true, m) if m > 0 => format!("{:<3}", format!("@{m}")),
            (true, _) => " • ".into(),
            _ => "   ".into(),
        };
        let ws = if multi {
            format!("  [{}]", x["workspace"].as_str().unwrap_or(""))
        } else {
            String::new()
        };
        writeln!(
            text,
            "{}  {mark} {}{ws}  {}",
            when(x["latest"].as_str()),
            x["name"].as_str().unwrap_or(""),
            x["id"].as_str().unwrap_or("")
        )?;
    }
    if total > out.len() {
        writeln!(text, "({} more; -n {total} for all)", total - out.len())?;
    }
    Out::new(json!(out), text)
}

pub fn unread(ctx: &Ctx) -> Result<Out> {
    let mut out: Vec<Value> = Vec::new();
    for s in open_workspaces(ctx.workspace.as_deref())? {
        let c = s.call(
            "client.counts",
            P::new()
                .s("thread_counts_by_channel", true)
                .s("org_wide_aware", true),
        )?;
        let convs = s.conversations()?;
        for k in count_rows(&c) {
            let mentions = k["mention_count"].as_u64().unwrap_or(0);
            if k["has_unreads"].as_bool() != Some(true) && mentions == 0 {
                continue;
            }
            let id = k["id"].as_str().unwrap_or("");
            let conv = convs
                .iter()
                .find(|c| c.id == id)
                .cloned()
                .unwrap_or_else(|| s.conversation_info(id));
            let r = s
                .call(
                    "conversations.history",
                    P::new()
                        .s("channel", id)
                        .o("oldest", k["last_read"].as_str())
                        .s("limit", 100),
                )
                .unwrap_or(json!({"messages": []}));
            let mut msgs: Vec<Value> = r["messages"].as_array().cloned().unwrap_or_default();
            msgs.reverse();
            let count = msgs.len();
            let last: Vec<Value> = msgs[count.saturating_sub(5)..]
                .iter()
                .map(|m| s.normalize(m))
                .collect();
            out.push(
                json!({"workspace": s.team_name(), "id": id, "name": conv.name, "kind": conv.kind,
                "mentions": mentions, "unread": count, "messages": last}),
            );
        }
        let th = &c["threads"];
        if th["has_unreads"].as_bool() == Some(true) {
            let n: u64 = th["unread_count_by_channel"]
                .as_object()
                .map(|o| o.values().filter_map(|v| v.as_u64()).sum())
                .unwrap_or(0);
            out.push(json!({"workspace": s.team_name(), "id": "threads", "name": "threads", "kind": "threads",
                "mentions": th["mention_count"].as_u64().unwrap_or(0), "unread": n, "messages": []}));
        }
    }
    let key = |x: &Value| {
        (
            x["mentions"].as_u64().unwrap_or(0),
            x["unread"].as_u64().unwrap_or(0),
        )
    };
    out.sort_by_key(|x| std::cmp::Reverse(key(x)));
    let mut text = String::new();
    if out.is_empty() {
        text.push_str("nothing unread\n");
    }
    for x in &out {
        let unread = x["unread"].as_u64().unwrap_or(0);
        let m = x["mentions"].as_u64().unwrap_or(0);
        let mentions = if m > 0 {
            format!(", {}", plural(m as usize, "mention"))
        } else {
            String::new()
        };
        writeln!(
            text,
            "{}  [{}]  {unread}{} unread{mentions}  {}",
            x["name"].as_str().unwrap_or(""),
            x["workspace"].as_str().unwrap_or(""),
            if unread >= 100 { "+" } else { "" },
            x["id"].as_str().unwrap_or("")
        )?;
        for msg in x["messages"].as_array().into_iter().flatten() {
            writeln!(text, "{}", line(msg, "  "))?;
        }
        if x["kind"] == "threads" {
            text.push_str("  (slack-cli threads lists them)\n");
        }
    }
    Out::new(json!(out), text)
}

pub struct ReadOpts {
    pub n: Option<usize>,
    pub before: Option<String>,
    pub since: Option<String>,
    pub all: bool,
    pub thread: Option<String>,
}

pub fn read(ctx: &Ctx, query: &str, o: &ReadOpts) -> Result<Out> {
    let since = o.since.as_deref().map(parse_since).transpose()?;
    let (s, chat) = find_chat(ctx, query)?;
    let thread = thread_arg(o.thread.as_deref(), &chat)?;
    let (messages, has_more) = s.history(
        &chat.conv.id,
        o.n.unwrap_or(20),
        o.before.as_deref(),
        since,
        o.all,
        thread.as_deref(),
    )?;
    let mut text = format!(
        "{}{}  [{}]\n",
        chat.conv.name,
        thread
            .as_ref()
            .map(|t| format!(" (thread {t})"))
            .unwrap_or_default(),
        s.team_name()
    );
    if messages.is_empty() {
        text.push_str("(no messages)\n");
    }
    for m in &messages {
        let indent = if thread.is_some() && m["ts"].as_str() != thread.as_deref() {
            "  "
        } else {
            ""
        };
        writeln!(text, "{}", line(m, indent))?;
    }
    if thread.is_none() && since.is_none() && !o.all && !messages.is_empty() {
        if has_more {
            writeln!(
                text,
                "(older: --before {})",
                messages[0]["ts"].as_str().unwrap_or("")
            )?;
        } else {
            text.push_str("(no older messages)\n");
        }
    }
    Out::new(
        json!({"workspace": s.team_name(), "chat": {"id": chat.conv.id, "name": chat.conv.name, "kind": chat.conv.kind},
               "thread": thread, "messages": messages, "hasMore": has_more}),
        text,
    )
}

pub fn search(ctx: &Ctx, query: &str, n: Option<usize>) -> Result<Out> {
    if query.trim().is_empty() {
        bail!("usage: slack-cli search <query>");
    }
    let mut out: Vec<Value> = Vec::new();
    for s in open_workspaces(ctx.workspace.as_deref())? {
        let r = s.call(
            "search.messages",
            P::new()
                .s("query", query)
                .s("count", n.unwrap_or(20).min(100))
                .s("sort", "timestamp")
                .s("sort_dir", "desc")
                .s("highlight", false),
        )?;
        for m in r["messages"]["matches"].as_array().into_iter().flatten() {
            let mut row = s.normalize(m);
            let ch = &m["channel"];
            let name = if ch["is_im"].as_bool() == Some(true) {
                format!("@{}", s.user_name(ch["user"].as_str().unwrap_or("")))
            } else if ch["is_mpim"].as_bool() == Some(true) {
                "group".into()
            } else {
                format!("#{}", ch["name"].as_str().unwrap_or(""))
            };
            row["workspace"] = json!(s.team_name());
            row["chat"] = json!({"id": ch["id"], "name": name});
            row["link"] = m["permalink"].clone();
            out.push(row);
        }
    }
    out.sort_by(|a, b| {
        b["ts"]
            .as_str()
            .unwrap_or("")
            .cmp(a["ts"].as_str().unwrap_or(""))
    });
    let mut text = String::new();
    if out.is_empty() {
        text.push_str("no matches\n");
    }
    for m in &out {
        writeln!(
            text,
            "{}\n    in {} [{}]  {}",
            line(m, ""),
            m["chat"]["name"].as_str().unwrap_or(""),
            m["workspace"].as_str().unwrap_or(""),
            m["link"].as_str().unwrap_or("")
        )?;
    }
    Out::new(json!(out), text)
}

/// Messages that mention you (activity feed), newest first.
pub fn mentions(ctx: &Ctx, n: Option<usize>) -> Result<Out> {
    let n = n.unwrap_or(20);
    let mut out: Vec<Value> = Vec::new();
    for s in open_workspaces(ctx.workspace.as_deref())? {
        let r = s.call(
            "activity.feed",
            P::new()
                .s("mode", "chrono_reads_and_unreads")
                .s(
                    "types",
                    "at_user,at_user_group,at_channel,at_everyone,keyword",
                )
                .s("limit", n.min(50)),
        )?;
        for it in r["items"].as_array().into_iter().flatten() {
            let m = &it["item"]["message"];
            let (Some(ch), Some(ts)) = (m["channel"].as_str(), m["ts"].as_str()) else {
                continue;
            };
            let thread = m["thread_ts"].as_str();
            let conv = s.conversation_info(ch);
            let mut row = match s.message_at(ch, ts, thread) {
                Some(msg) => s.normalize(&msg),
                None => {
                    json!({"ts": ts, "time": ts_to_iso(ts), "from": m["author_user_id"], "fromName": s.user_name(m["author_user_id"].as_str().unwrap_or("")), "text": ""})
                }
            };
            row["workspace"] = json!(s.team_name());
            row["chat"] = json!({"id": ch, "name": conv.name});
            row["kind"] = it["item"]["type"].clone();
            row["unread"] = it["is_unread"].clone();
            out.push(row);
        }
    }
    out.sort_by(|a, b| {
        b["ts"]
            .as_str()
            .unwrap_or("")
            .cmp(a["ts"].as_str().unwrap_or(""))
    });
    out.truncate(n);
    let mut text = String::new();
    if out.is_empty() {
        text.push_str("no mentions\n");
    }
    for m in &out {
        let thread = m["threadTs"]
            .as_str()
            .filter(|t| Some(*t) != m["ts"].as_str());
        writeln!(
            text,
            "{}{}\n    in {} [{}]{}",
            if m["unread"].as_bool() == Some(true) {
                "• "
            } else {
                ""
            },
            line(m, ""),
            m["chat"]["name"].as_str().unwrap_or(""),
            m["workspace"].as_str().unwrap_or(""),
            thread.map(|t| format!(", thread {t}")).unwrap_or_default()
        )?;
    }
    Out::new(json!(out), text)
}

/// Threads you follow, newest activity first.
pub fn threads(ctx: &Ctx, n: Option<usize>) -> Result<Out> {
    let mut out: Vec<Value> = Vec::new();
    for s in open_workspaces(ctx.workspace.as_deref())? {
        let r = s.call(
            "subscriptions.thread.getView",
            P::new().s("limit", n.unwrap_or(20).min(50)),
        )?;
        for t in r["threads"].as_array().into_iter().flatten() {
            let root = &t["root_msg"];
            let ch = root["channel"].as_str().unwrap_or("");
            let conv = s.conversation_info(ch);
            let replies: Vec<Value> = t["latest_replies"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|m| s.normalize(m))
                .collect();
            out.push(json!({
                "workspace": s.team_name(),
                "chat": {"id": ch, "name": conv.name},
                "root": s.normalize(root),
                "unread": t["unread_replies"].as_array().map_or(0, |a| a.len()),
                "latestReplies": replies,
            }));
        }
    }
    let mut text = String::new();
    if out.is_empty() {
        text.push_str("no threads\n");
    }
    for t in &out {
        let unread = t["unread"].as_u64().unwrap_or(0);
        writeln!(
            text,
            "{} [{}]  --thread {}{}",
            t["chat"]["name"].as_str().unwrap_or(""),
            t["workspace"].as_str().unwrap_or(""),
            t["root"]["ts"].as_str().unwrap_or(""),
            if unread > 0 {
                format!("  ({unread} unread)")
            } else {
                String::new()
            }
        )?;
        writeln!(text, "{}", line(&t["root"], "  "))?;
        for m in t["latestReplies"].as_array().into_iter().flatten() {
            writeln!(text, "{}", line(m, "    "))?;
        }
    }
    Out::new(json!(out), text)
}

pub fn info(ctx: &Ctx, query: &str) -> Result<Out> {
    let (s, chat) = find_chat(ctx, query)?;
    let r = s.call(
        "conversations.info",
        P::new()
            .s("channel", &chat.conv.id)
            .s("include_num_members", true),
    )?;
    let c = &r["channel"];
    let created = c["created"].as_i64().map(local_time).unwrap_or_default();
    let creator = c["creator"]
        .as_str()
        .map(|u| s.user_name(u))
        .unwrap_or_default();
    let mut text = format!(
        "{}  {}  [{}]\n",
        chat.conv.name,
        chat.conv.id,
        s.team_name()
    );
    writeln!(
        text,
        "kind: {}{}",
        chat.conv.kind,
        if c["is_archived"].as_bool() == Some(true) {
            " (archived)"
        } else {
            ""
        }
    )?;
    if let Some(n) = c["num_members"].as_u64() {
        writeln!(text, "members: {n}")?;
    }
    for (label, key) in [("topic", "topic"), ("purpose", "purpose")] {
        if let Some(v) = c[key]["value"].as_str().filter(|v| !v.is_empty()) {
            writeln!(text, "{label}: {}", s.plain_text(v))?;
        }
    }
    if !created.is_empty() {
        writeln!(
            text,
            "created: {created}{}",
            if creator.is_empty() {
                String::new()
            } else {
                format!(" by {creator}")
            }
        )?;
    }
    Out::new(
        json!({"workspace": s.team_name(), "chat": chat_json(&chat.conv), "info": c}),
        text,
    )
}

pub fn members(ctx: &Ctx, query: &str) -> Result<Out> {
    let (s, chat) = find_chat(ctx, query)?;
    let ids = s.paginate(
        "conversations.members",
        P::new().s("channel", &chat.conv.id),
        "members",
        usize::MAX,
    )?;
    let users = s.users()?;
    let mut rows: Vec<Value> = ids
        .iter()
        .filter_map(|v| v.as_str())
        .map(|id| match users.get(id) {
            Some(u) => serde_json::to_value(u).unwrap(),
            None => json!({"id": id, "name": s.user_name(id)}),
        })
        .collect();
    rows.sort_by_key(|u| fold(u["name"].as_str().unwrap_or("")));
    let mut text = format!("{}: {}\n", chat.conv.name, plural(rows.len(), "member"));
    for u in &rows {
        writeln!(
            text,
            "  {}  @{}  {}",
            u["name"].as_str().unwrap_or(""),
            u["handle"].as_str().unwrap_or(""),
            u["id"].as_str().unwrap_or("")
        )?;
    }
    Out::new(
        json!({"chat": chat_json(&chat.conv), "members": rows}),
        text,
    )
}

pub fn people(ctx: &Ctx, filter: &str) -> Result<Out> {
    let mut rows = Vec::new();
    for s in open_workspaces(ctx.workspace.as_deref())? {
        let f = fold(filter);
        for u in s.users()?.into_values() {
            if u.deleted {
                continue;
            }
            let hay = [Some(&u.name), Some(&u.handle), u.real_name.as_ref()];
            if !f.is_empty() && !hay.iter().flatten().any(|n| fold(n).contains(&f)) {
                continue;
            }
            let mut v = serde_json::to_value(&u)?;
            v["workspace"] = json!(s.team_name());
            rows.push(v);
        }
    }
    rows.sort_by_key(|u| fold(u["name"].as_str().unwrap_or("")));
    let mut text = String::new();
    for u in &rows {
        writeln!(
            text,
            "{}  @{}{}  {}{}",
            u["name"].as_str().unwrap_or(""),
            u["handle"].as_str().unwrap_or(""),
            u["realName"]
                .as_str()
                .filter(|r| Some(*r) != u["name"].as_str())
                .map(|r| format!(" ({r})"))
                .unwrap_or_default(),
            u["id"].as_str().unwrap_or(""),
            if u["bot"].as_bool() == Some(true) {
                "  [bot]"
            } else {
                ""
            }
        )?;
    }
    if rows.is_empty() {
        text.push_str("no one\n");
    }
    Out::new(json!(rows), text)
}

pub fn profile(ctx: &Ctx, who: Option<&str>) -> Result<Out> {
    let s = single(ctx)?;
    let u = s.resolve_user(who.unwrap_or("me"), false)?;
    let info = s.call("users.info", P::new().s("user", &u.id))?;
    let presence = s.call("users.getPresence", P::new().s("user", &u.id)).ok();
    let p = &info["user"]["profile"];
    let mut text = format!("{}  @{}  {}\n", u.name, u.handle, u.id);
    let field = |k: &str| p[k].as_str().filter(|v| !v.is_empty());
    if let Some(r) = u.real_name.as_ref().filter(|r| **r != u.name) {
        writeln!(text, "name: {r}")?;
    }
    for (label, k) in [("title", "title"), ("email", "email"), ("phone", "phone")] {
        if let Some(v) = field(k) {
            writeln!(text, "{label}: {v}")?;
        }
    }
    if field("status_text").is_some() || field("status_emoji").is_some() {
        let until = p["status_expiration"]
            .as_i64()
            .filter(|t| *t > 0)
            .map(|t| format!(" (until {})", local_time(t)));
        writeln!(
            text,
            "status: {} {}{}",
            field("status_emoji").unwrap_or(""),
            field("status_text").unwrap_or(""),
            until.unwrap_or_default()
        )?;
    }
    if let Some(tz) = info["user"]["tz"].as_str() {
        writeln!(text, "time zone: {tz}")?;
    }
    if let Some(pr) = &presence {
        writeln!(text, "presence: {}", pr["presence"].as_str().unwrap_or("?"))?;
    }
    Out::new(json!({"user": info["user"], "presence": presence}), text)
}

pub fn link(ctx: &Ctx, args: &[String]) -> Result<Out> {
    let (s, chat, ts, _) = find_message(ctx, args)?;
    let url = s
        .permalink(&chat.conv.id, &ts)
        .ok_or_else(|| anyhow!("Slack gave no link for that message"))?;
    Out::new(json!({"link": url}), format!("{url}\n"))
}

// ---- sending and changing messages ----

pub fn send(ctx: &Ctx, query: &str, words: &[String], thread: Option<&str>) -> Result<Out> {
    let text = text_arg(words)?;
    let (s, chat) = find_chat(ctx, query)?;
    let thread = thread_arg(thread, &chat)?;
    let r = s.call(
        "chat.postMessage",
        P::new()
            .s("channel", &chat.conv.id)
            .s("text", s.markup(&text))
            .o("thread_ts", thread)
            .s("unfurl_links", true),
    )?;
    Out::new(
        json!({"workspace": s.team_name(), "chat": chat_json(&chat.conv), "ts": r["ts"], "channel": r["channel"]}),
        format!(
            "sent to {} [{}] (ts {})\n",
            chat.conv.name,
            s.team_name(),
            r["ts"].as_str().unwrap_or("")
        ),
    )
}

pub fn reply(ctx: &Ctx, args: &[String], broadcast: bool) -> Result<Out> {
    let (s, chat, ts, rest) = find_message(ctx, args)?;
    let text = text_arg(&rest)?;
    // a reply's own ts belongs to its thread's root
    let root = match chat.thread_ts.clone() {
        Some(t) => t,
        None => s
            .message_at(&chat.conv.id, &ts, None)
            .and_then(|m| m["thread_ts"].as_str().map(str::to_string))
            .unwrap_or(ts),
    };
    let r = s.call(
        "chat.postMessage",
        P::new()
            .s("channel", &chat.conv.id)
            .s("text", s.markup(&text))
            .s("thread_ts", &root)
            .o("reply_broadcast", broadcast.then_some(true))
            .s("unfurl_links", true),
    )?;
    Out::new(
        json!({"workspace": s.team_name(), "chat": chat_json(&chat.conv), "thread": root, "ts": r["ts"]}),
        format!(
            "replied in {} (thread {root}, ts {})\n",
            chat.conv.name,
            r["ts"].as_str().unwrap_or("")
        ),
    )
}

pub fn send_file(
    ctx: &Ctx,
    query: &str,
    files: &[String],
    message: Option<&str>,
    thread: Option<&str>,
) -> Result<Out> {
    if files.is_empty() {
        bail!("usage: slack-cli send-file <chat> <path...> [-m <text>]");
    }
    for f in files {
        if !Path::new(f).is_file() {
            bail!("not a file: {f}");
        }
    }
    let (s, chat) = find_chat(ctx, query)?;
    let mut ids = Vec::new();
    for f in files {
        let data = std::fs::read(f).with_context(|| format!("reading {f}"))?;
        let name = Path::new(f)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| f.clone());
        let u = s.call(
            "files.getUploadURLExternal",
            P::new().s("filename", &name).s("length", data.len()),
        )?;
        s.upload(u["upload_url"].as_str().unwrap_or(""), &name, &data)?;
        ids.push(json!({"id": u["file_id"], "title": name}));
    }
    let r = s.call(
        "files.completeUploadExternal",
        P::new()
            .j("files", &json!(ids))
            .s("channel_id", &chat.conv.id)
            .o("initial_comment", message.map(|m| s.markup(m)))
            .o("thread_ts", thread_arg(thread, &chat)?),
    )?;
    Out::new(
        json!({"workspace": s.team_name(), "chat": chat_json(&chat.conv), "files": r["files"]}),
        format!(
            "sent {} to {} [{}]\n",
            plural(ids.len(), "file"),
            chat.conv.name,
            s.team_name()
        ),
    )
}

pub fn edit(ctx: &Ctx, args: &[String]) -> Result<Out> {
    let (s, chat, ts, rest) = find_message(ctx, args)?;
    let text = text_arg(&rest)?;
    s.call(
        "chat.update",
        P::new()
            .s("channel", &chat.conv.id)
            .s("ts", &ts)
            .s("text", s.markup(&text)),
    )?;
    Out::new(
        json!({"chat": chat_json(&chat.conv), "ts": ts}),
        format!("edited {ts} in {}\n", chat.conv.name),
    )
}

pub fn delete(ctx: &Ctx, args: &[String]) -> Result<Out> {
    let (s, chat, ts, _) = find_message(ctx, args)?;
    s.call(
        "chat.delete",
        P::new().s("channel", &chat.conv.id).s("ts", &ts),
    )?;
    Out::new(
        json!({"chat": chat_json(&chat.conv), "ts": ts}),
        format!("deleted {ts} in {}\n", chat.conv.name),
    )
}

fn emoji_name(e: &str) -> String {
    e.trim().trim_matches(':').to_string()
}

pub fn react(ctx: &Ctx, args: &[String], remove: bool) -> Result<Out> {
    let (s, chat, ts, rest) = find_message(ctx, args)?;
    if rest.is_empty() {
        bail!("which emoji? e.g. :+1: or heart");
    }
    for e in &rest {
        let name = emoji_name(e);
        let method = if remove {
            "reactions.remove"
        } else {
            "reactions.add"
        };
        match s.call(
            method,
            P::new()
                .s("channel", &chat.conv.id)
                .s("timestamp", &ts)
                .s("name", &name),
        ) {
            Err(e)
                if e.to_string().contains("already_reacted")
                    || e.to_string().contains("no_reaction") => {}
            r => {
                r?;
            }
        }
    }
    let names: Vec<String> = rest
        .iter()
        .map(|e| format!(":{}:", emoji_name(e)))
        .collect();
    Out::new(
        json!({"chat": chat_json(&chat.conv), "ts": ts, "reactions": names, "removed": remove}),
        format!(
            "{} {} on {ts} in {}\n",
            if remove { "removed" } else { "reacted" },
            names.join(" "),
            chat.conv.name
        ),
    )
}

pub fn pin(ctx: &Ctx, args: &[String], remove: bool) -> Result<Out> {
    let (s, chat, ts, _) = find_message(ctx, args)?;
    s.call(
        if remove { "pins.remove" } else { "pins.add" },
        P::new().s("channel", &chat.conv.id).s("timestamp", &ts),
    )?;
    Out::new(
        json!({"chat": chat_json(&chat.conv), "ts": ts, "pinned": !remove}),
        format!(
            "{} {ts} in {}\n",
            if remove { "unpinned" } else { "pinned" },
            chat.conv.name
        ),
    )
}

pub fn pins(ctx: &Ctx, query: &str) -> Result<Out> {
    let (s, chat) = find_chat(ctx, query)?;
    let r = s.call("pins.list", P::new().s("channel", &chat.conv.id))?;
    let msgs: Vec<Value> = r["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["message"].is_object())
        .map(|i| s.normalize(&i["message"]))
        .collect();
    let mut text = format!("pinned in {}\n", chat.conv.name);
    if msgs.is_empty() {
        text.push_str("(nothing pinned)\n");
    }
    for m in &msgs {
        writeln!(
            text,
            "{}  (ts {})",
            line(m, "  "),
            m["ts"].as_str().unwrap_or("")
        )?;
    }
    Out::new(
        json!({"chat": chat_json(&chat.conv), "messages": msgs}),
        text,
    )
}

pub fn mark_read(ctx: &Ctx, args: &[String]) -> Result<Out> {
    let Some(q) = args.first() else {
        bail!("which chat?")
    };
    let (s, chat) = find_chat(ctx, q)?;
    let ts = match args.get(1).or(chat.message_ts.as_ref()) {
        Some(t) => normalize_ts(t).ok_or_else(|| anyhow!("\"{t}\" is not a message ts"))?,
        None => s.call(
            "conversations.history",
            P::new().s("channel", &chat.conv.id).s("limit", 1),
        )?["messages"][0]["ts"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| anyhow!("{} has no messages", chat.conv.name))?,
    };
    s.call(
        "conversations.mark",
        P::new().s("channel", &chat.conv.id).s("ts", &ts),
    )?;
    Out::new(
        json!({"chat": chat_json(&chat.conv), "ts": ts}),
        format!("marked {} read up to {ts}\n", chat.conv.name),
    )
}

// ---- drafts and scheduled messages (Slack keeps both as drafts) ----

fn create_draft(
    s: &Slack,
    chat: &ChatRef,
    text: &str,
    thread: Option<String>,
    at: i64,
) -> Result<Value> {
    let mut dest = json!({"channel_id": chat.conv.id});
    if let Some(t) = thread {
        dest["thread_ts"] = json!(t);
    }
    let r = s.call(
        "drafts.create",
        P::new()
            .s("client_msg_id", uuid::Uuid::new_v4())
            .j("blocks", &s.rich_text_blocks(&s.markup(text)))
            .j("destinations", &json!([dest]))
            .j("file_ids", &json!([]))
            // Slack refuses a scheduled draft that is not "from the composer"
            // (scheduled_draft_cannot_be_attached); a plain draft is fine either way.
            .s("is_from_composer", at > 0)
            .s("date_scheduled", at),
    )?;
    Ok(r["draft"].clone())
}

pub fn schedule(
    ctx: &Ctx,
    query: &str,
    at: &str,
    words: &[String],
    thread: Option<&str>,
) -> Result<Out> {
    let at = parse_future(at)?;
    if at <= chrono::Utc::now().timestamp() + 30 {
        bail!("schedule at least a minute ahead");
    }
    let text = text_arg(words)?;
    let (s, chat) = find_chat(ctx, query)?;
    let d = create_draft(&s, &chat, &text, thread_arg(thread, &chat)?, at)?;
    Out::new(
        json!({"workspace": s.team_name(), "chat": chat_json(&chat.conv), "id": d["id"], "at": at}),
        format!(
            "scheduled for {} in {} (id {})\n",
            local_time(at),
            chat.conv.name,
            d["id"].as_str().unwrap_or("")
        ),
    )
}

pub fn draft(ctx: &Ctx, query: &str, words: &[String], thread: Option<&str>) -> Result<Out> {
    let text = text_arg(words)?;
    let (s, chat) = find_chat(ctx, query)?;
    let d = create_draft(&s, &chat, &text, thread_arg(thread, &chat)?, 0)?;
    Out::new(
        json!({"workspace": s.team_name(), "chat": chat_json(&chat.conv), "id": d["id"]}),
        format!(
            "draft saved in {} (id {})\n",
            chat.conv.name,
            d["id"].as_str().unwrap_or("")
        ),
    )
}

fn live_drafts(s: &Slack) -> Result<Vec<Value>> {
    let all = s.paginate("drafts.list", P::new().s("limit", 100), "drafts", 1000)?;
    Ok(all
        .into_iter()
        .filter(|d| d["is_deleted"].as_bool() != Some(true) && d["is_sent"].as_bool() != Some(true))
        .collect())
}

/// Drafts, or the scheduled messages (drafts with a send time).
pub fn drafts(ctx: &Ctx, scheduled: bool) -> Result<Out> {
    let mut rows = Vec::new();
    for s in open_workspaces(ctx.workspace.as_deref())? {
        for d in live_drafts(&s)? {
            let at = d["date_scheduled"].as_i64().unwrap_or(0);
            if scheduled != (at > 0) {
                continue;
            }
            let dest = &d["destinations"][0];
            let chat = dest["channel_id"]
                .as_str()
                .map(|c| s.conversation_info(c).name)
                .or_else(|| {
                    dest["user_ids"].as_array().map(|u| {
                        u.iter()
                            .filter_map(|x| x.as_str())
                            .map(|x| format!("@{}", s.user_name(x)))
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                })
                .unwrap_or_default();
            rows.push(json!({
                "workspace": s.team_name(),
                "id": d["id"],
                "chat": {"id": dest["channel_id"], "name": chat},
                "thread": dest["thread_ts"],
                "text": s.plain_text(&crate::slack::message_text(&d)),
                "at": if at > 0 { json!(at) } else { Value::Null },
                "updated": d["last_updated_ts"],
            }));
        }
    }
    rows.sort_by_key(|r| r["at"].as_i64().unwrap_or(0));
    let mut text = String::new();
    if rows.is_empty() {
        text.push_str(if scheduled {
            "nothing scheduled\n"
        } else {
            "no drafts\n"
        });
    }
    for r in &rows {
        let at = r["at"]
            .as_i64()
            .map(|t| format!("{}  ", local_time(t)))
            .unwrap_or_default();
        writeln!(
            text,
            "{at}{}: {}  (id {})",
            r["chat"]["name"].as_str().unwrap_or(""),
            r["text"].as_str().unwrap_or("").replace('\n', " "),
            r["id"].as_str().unwrap_or("")
        )?;
    }
    Out::new(json!(rows), text)
}

pub fn delete_draft(ctx: &Ctx, id: &str) -> Result<Out> {
    for s in open_workspaces(ctx.workspace.as_deref())? {
        if let Some(d) = live_drafts(&s)?
            .into_iter()
            .find(|d| d["id"].as_str() == Some(id))
        {
            s.call(
                "drafts.delete",
                P::new()
                    .s("draft_id", id)
                    // Slack wants a time after the draft's last change (else
                    // draft_has_conflict): now, or just after that change.
                    .s("client_last_updated_ts", {
                        let last = d["last_updated_ts"]
                            .as_str()
                            .and_then(|t| t.parse::<f64>().ok())
                            .unwrap_or(0.0);
                        let now = chrono::Utc::now().timestamp_micros() as f64 / 1e6;
                        format!("{:.6}", now.max(last + 0.001))
                    }),
            )?;
            return Out::new(
                json!({"id": id, "deleted": true}),
                format!("deleted {id}\n"),
            );
        }
    }
    bail!("no draft or scheduled message {id} (slack-cli drafts / scheduled list them)")
}

// ---- files ----

fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let name = match name.replace(['/', '\\', '\0'], "_") {
        n if n.is_empty() || n == "." || n == ".." => "file".to_string(),
        n => n,
    };
    let p = dir.join(&name);
    if !p.exists() {
        return p;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((a, b)) if !a.is_empty() => (a.to_string(), format!(".{b}")),
        _ => (name.clone(), String::new()),
    };
    (1..)
        .map(|i| dir.join(format!("{stem} ({i}){ext}")))
        .find(|p| !p.exists())
        .unwrap()
}

/// Files by id (F…), or every file of a message (<chat> <ts> or its link).
pub fn download(ctx: &Ctx, args: &[String], dir: Option<&str>) -> Result<Out> {
    let dir = PathBuf::from(dir.unwrap_or("."));
    std::fs::create_dir_all(&dir)?;
    let mut jobs: Vec<(std::rc::Rc<Slack>, Value)> = Vec::new();
    let file_ids: Vec<&String> = args
        .iter()
        .filter(|a| a.starts_with('F') && a.chars().all(|c| c.is_ascii_alphanumeric()))
        .collect();
    if !file_ids.is_empty() && file_ids.len() == args.len() {
        let list: Vec<std::rc::Rc<Slack>> = open_workspaces(ctx.workspace.as_deref())?
            .into_iter()
            .map(std::rc::Rc::new)
            .collect();
        for id in file_ids {
            let found = list.iter().find_map(|s| {
                s.call("files.info", P::new().s("file", id))
                    .ok()
                    .map(|r| (s.clone(), r["file"].clone()))
            });
            jobs.push(found.ok_or_else(|| anyhow!("no file {id}"))?);
        }
    } else {
        let (s, chat, ts, _) = find_message(ctx, args)?;
        let m = s
            .message_at(&chat.conv.id, &ts, chat.thread_ts.as_deref())
            .ok_or_else(|| anyhow!("no message {ts}"))?;
        let s = std::rc::Rc::new(s);
        for f in m["files"].as_array().into_iter().flatten() {
            jobs.push((s.clone(), f.clone()));
        }
        if jobs.is_empty() {
            bail!("that message has no files");
        }
    }
    let mut saved = Vec::new();
    let mut text = String::new();
    for (s, f) in jobs {
        let url = f["url_private_download"]
            .as_str()
            .or(f["url_private"].as_str())
            .ok_or_else(|| anyhow!("file {} has no download link", f["id"]))?;
        let data = s.download(url)?;
        let name = f["name"].as_str().or(f["title"].as_str()).unwrap_or("file");
        let path = unique_path(&dir, name);
        std::fs::write(&path, &data)?;
        writeln!(text, "saved {} ({} bytes)", path.display(), data.len())?;
        saved.push(json!({"id": f["id"], "name": name, "path": path, "size": data.len()}));
    }
    Out::new(json!(saved), text)
}

// ---- you ----

pub fn set_status(
    ctx: &Ctx,
    words: &[String],
    emoji: Option<&str>,
    until: Option<&str>,
) -> Result<Out> {
    let s = single(ctx)?;
    let text = words.join(" ");
    let exp = until.map(parse_future).transpose()?.unwrap_or(0);
    let emoji = emoji
        .map(|e| format!(":{}:", emoji_name(e)))
        .unwrap_or_default();
    s.call(
        "users.profile.set",
        P::new().j(
            "profile",
            &json!({"status_text": text, "status_emoji": emoji, "status_expiration": exp}),
        ),
    )?;
    let shown = if text.is_empty() && emoji.is_empty() {
        "status cleared".to_string()
    } else {
        format!(
            "status: {emoji} {text}{}",
            if exp > 0 {
                format!(" (until {})", local_time(exp))
            } else {
                String::new()
            }
        )
    };
    Out::new(
        json!({"text": text, "emoji": emoji, "expiration": exp}),
        format!("{}\n", shown.replace("  ", " ")),
    )
}

pub fn presence(ctx: &Ctx, set: Option<&str>) -> Result<Out> {
    let s = single(ctx)?;
    if let Some(p) = set {
        let p = match p {
            "away" => "away",
            "auto" | "active" | "online" => "auto",
            _ => bail!("presence is auto or away"),
        };
        s.call("users.setPresence", P::new().s("presence", p))?;
    }
    let r = s.call("users.getPresence", P::new())?;
    let shown = format!(
        "{}{}\n",
        r["presence"].as_str().unwrap_or("?"),
        if r["manual_away"].as_bool() == Some(true) {
            " (set to away)"
        } else {
            ""
        }
    );
    Out::new(r, shown)
}

pub fn dnd(ctx: &Ctx, action: Option<&str>, minutes: Option<&str>) -> Result<Out> {
    let s = single(ctx)?;
    match action {
        Some("on") | Some("snooze") => {
            let m = parse_minutes(minutes.unwrap_or("60"))?;
            s.call("dnd.setSnooze", P::new().s("num_minutes", m))?;
        }
        Some("off") | Some("end") => {
            if let Err(e) = s.call("dnd.endSnooze", P::new())
                && !e.to_string().contains("snooze_not_active")
            {
                return Err(e);
            }
        }
        None | Some("info") | Some("status") => {}
        Some(other) => bail!("dnd: \"{other}\"? use: dnd, dnd on [30m|2h], dnd off"),
    }
    let r = s.call("dnd.info", P::new())?;
    let mut text = String::new();
    if r["snooze_enabled"].as_bool() == Some(true) {
        writeln!(
            text,
            "notifications paused until {}",
            local_time(r["snooze_endtime"].as_i64().unwrap_or(0))
        )?;
    } else {
        text.push_str("notifications on\n");
    }
    if r["dnd_enabled"].as_bool() == Some(true) {
        writeln!(
            text,
            "do-not-disturb hours: next {} to {}",
            local_time(r["next_dnd_start_ts"].as_i64().unwrap_or(0)),
            local_time(r["next_dnd_end_ts"].as_i64().unwrap_or(0))
        )?;
    }
    Out::new(r, text)
}

/// Saved for later: list, add, done, remove.
pub fn later(
    ctx: &Ctx,
    action: &str,
    args: &[String],
    due: Option<&str>,
    all: bool,
) -> Result<Out> {
    match action {
        "list" => {
            let mut rows = Vec::new();
            for s in open_workspaces(ctx.workspace.as_deref())? {
                for it in saved_items(&s, all)? {
                    if it["item_type"] != "message" {
                        continue;
                    }
                    let ch = it["item_id"].as_str().unwrap_or("");
                    let ts = it["ts"].as_str().unwrap_or("");
                    let msg = s.message_at(ch, ts, None).map(|m| s.normalize(&m));
                    rows.push(json!({
                        "workspace": s.team_name(),
                        "chat": {"id": ch, "name": s.conversation_info(ch).name},
                        "ts": ts,
                        "due": it["date_due"].as_i64().filter(|d| *d > 0),
                        "state": it["state"],
                        "message": msg,
                    }));
                }
            }
            let mut text = String::new();
            if rows.is_empty() {
                text.push_str("nothing saved for later\n");
            }
            for r in &rows {
                let due = r["due"]
                    .as_i64()
                    .map(|d| format!("  due {}", local_time(d)))
                    .unwrap_or_default();
                let done = if r["state"] == "completed" {
                    "  [done]"
                } else {
                    ""
                };
                writeln!(
                    text,
                    "{} [{}]  {}{due}{done}",
                    r["chat"]["name"].as_str().unwrap_or(""),
                    r["workspace"].as_str().unwrap_or(""),
                    r["ts"].as_str().unwrap_or("")
                )?;
                if r["message"].is_object() {
                    writeln!(text, "{}", line(&r["message"], "  "))?;
                }
            }
            Out::new(json!(rows), text)
        }
        "add" | "done" | "undone" | "remove" => {
            let (s, chat, ts, _) = find_message(ctx, args)?;
            let base = P::new()
                .s("item_type", "message")
                .s("item_id", &chat.conv.id)
                .s("ts", &ts);
            let what = match action {
                "add" => {
                    s.call(
                        "saved.add",
                        base.o("date_due", due.map(parse_future).transpose()?),
                    )?;
                    "saved for later"
                }
                "done" => {
                    s.call("saved.update", base.s("mark", "completed"))?;
                    "marked done"
                }
                "undone" => {
                    s.call("saved.update", base.s("mark", "uncompleted"))?;
                    "marked not done"
                }
                _ => {
                    s.call("saved.delete", base)?;
                    "removed from later"
                }
            };
            Out::new(
                json!({"chat": chat_json(&chat.conv), "ts": ts, "action": action}),
                format!("{what}: {ts} in {}\n", chat.conv.name),
            )
        }
        other => bail!("later {other}? use: later [list|add|done|undone|remove]"),
    }
}

/// Items in Slack's Later list (saved messages and reminders): the open ones, and with
/// `done` the completed ones too (Slack lists those only when asked).
fn saved_items(s: &Slack, done: bool) -> Result<Vec<Value>> {
    let mut items = s.paginate("saved.list", P::new().s("limit", 50), "saved_items", 500)?;
    if done {
        items.extend(s.paginate(
            "saved.list",
            P::new().s("limit", 50).s("filter", "completed"),
            "saved_items",
            500,
        )?);
    }
    items.retain(|it| it["is_archived"].as_bool() != Some(true));
    let mut seen = std::collections::HashSet::new();
    items.retain(|it| seen.insert((it["item_id"].to_string(), it["ts"].to_string())));
    Ok(items)
}

fn reminder_row(s: &Slack, it: &Value) -> Value {
    json!({
        "id": it["item_id"],
        "text": s.plain_text(&crate::slack::message_text(&json!({"blocks": it["description"]}))),
        "due": it["date_due"].as_i64().filter(|d| *d > 0),
        "state": it["state"],
    })
}

/// Reminders. Slack keeps them in the Later list (item_type "reminder", ids Sa…); the old
/// reminders.list no longer shows them.
pub fn remind(ctx: &Ctx, action: &str, args: &[String]) -> Result<Out> {
    let s = single(ctx)?;
    match action {
        "list" => {
            let mut rows: Vec<Value> = saved_items(&s, false)?
                .iter()
                .filter(|it| it["item_type"] == "reminder")
                .map(|it| reminder_row(&s, it))
                .collect();
            rows.sort_by_key(|x| x["due"].as_i64().unwrap_or(i64::MAX));
            let mut text = String::new();
            if rows.is_empty() {
                text.push_str("no reminders\n");
            }
            for x in &rows {
                let at = x["due"]
                    .as_i64()
                    .map(local_time)
                    .unwrap_or_else(|| "(no time)".into());
                writeln!(
                    text,
                    "{at}  {}  (id {})",
                    x["text"].as_str().unwrap_or("").replace('\n', " "),
                    x["id"].as_str().unwrap_or("")
                )?;
            }
            Out::new(json!(rows), text)
        }
        "add" => {
            let Some((at, words)) = args.split_first() else {
                bail!("usage: slack-cli remind add <when> <text...>")
            };
            let at = parse_future(at)?;
            let text = text_arg(words)?;
            s.call("reminders.add", P::new().s("text", &text).s("time", at))?;
            // The id that done/delete take is the Later item's.
            let item = saved_items(&s, false)?
                .into_iter()
                .filter(|it| it["item_type"] == "reminder" && it["date_due"].as_i64() == Some(at))
                .max_by_key(|it| it["date_created"].as_i64().unwrap_or(0));
            let row = item
                .map(|it| reminder_row(&s, &it))
                .unwrap_or(json!({"text": text, "due": at}));
            Out::new(
                row.clone(),
                format!(
                    "reminder at {}: {text} (id {})\n",
                    local_time(at),
                    row["id"].as_str().unwrap_or("?")
                ),
            )
        }
        "done" | "delete" => {
            let Some(id) = args.first() else {
                bail!("which reminder id? (slack-cli remind lists them)")
            };
            let base = P::new().s("item_type", "reminder").s("item_id", id);
            if action == "done" {
                s.call("saved.update", base.s("mark", "completed"))?;
            } else {
                s.call("saved.delete", base)?;
            }
            Out::new(
                json!({"id": id, "action": action}),
                format!(
                    "{} {id}\n",
                    if action == "done" {
                        "completed"
                    } else {
                        "deleted"
                    }
                ),
            )
        }
        other => bail!("remind {other}? use: remind [list|add|done|delete]"),
    }
}

// ---- channels and people ----

pub fn open(ctx: &Ctx, people: &[String], message: Option<&str>) -> Result<Out> {
    if people.is_empty() {
        bail!("usage: slack-cli dm <person...> [-m <text>]");
    }
    let s = single(ctx)?;
    let ids: Vec<String> = people
        .iter()
        .map(|p| s.resolve_user(p, true).map(|u| u.id))
        .collect::<Result<_>>()?;
    let chat = s.open_dm(&ids)?;
    let mut text = format!("{}  {}\n", chat.conv.name, chat.conv.id);
    let mut sent = Value::Null;
    if let Some(m) = message {
        let r = s.call(
            "chat.postMessage",
            P::new().s("channel", &chat.conv.id).s("text", s.markup(m)),
        )?;
        writeln!(text, "sent (ts {})", r["ts"].as_str().unwrap_or(""))?;
        sent = r["ts"].clone();
    }
    s.forget_conversations();
    Out::new(json!({"chat": chat_json(&chat.conv), "sent": sent}), text)
}

pub fn channel(ctx: &Ctx, action: &str, args: &[String], private: bool) -> Result<Out> {
    let need = |n: usize, usage: &str| -> Result<()> {
        if args.len() < n {
            bail!("usage: slack-cli channel {action} {usage}");
        }
        Ok(())
    };
    let (s, conv, msg, result) = match action {
        "create" => {
            need(1, "<name> [--private]")?;
            let s = single(ctx)?;
            let name = args[0].trim_start_matches('#').to_string();
            let r = s.call(
                "conversations.create",
                P::new().s("name", &name).s("is_private", private),
            )?;
            let conv = s.slim_conversation(&r["channel"]);
            (s, conv, "created", r["channel"].clone())
        }
        "join" => {
            need(1, "<#channel>")?;
            let s = single(ctx)?;
            let q = args[0].trim_start_matches('#');
            let id = if regex::Regex::new(r"^C[A-Z0-9]{6,}$").unwrap().is_match(q) {
                q.to_string()
            } else {
                // a channel you are not in yet
                let all = s.paginate(
                    "conversations.list",
                    P::new()
                        .s("types", "public_channel")
                        .s("exclude_archived", true)
                        .s("limit", 1000),
                    "channels",
                    usize::MAX,
                )?;
                let f = fold(q);
                let mut hits: Vec<&Value> = all
                    .iter()
                    .filter(|c| fold(c["name"].as_str().unwrap_or("")) == f)
                    .collect();
                let mut partial = false;
                if hits.is_empty() {
                    partial = true;
                    hits = all
                        .iter()
                        .filter(|c| fold(c["name"].as_str().unwrap_or("")).contains(&f))
                        .collect();
                }
                match hits.len() {
                    // joining is acting: the whole name, as for sending
                    _ if partial && !hits.is_empty() => bail!(
                        "no public channel is called exactly \"{q}\"; did you mean {}?",
                        hits.iter()
                            .take(8)
                            .map(|c| format!("#{}", c["name"].as_str().unwrap_or("")))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    1 => hits[0]["id"].as_str().unwrap_or("").to_string(),
                    0 => bail!("no public channel \"{q}\""),
                    _ => bail!(
                        "\"{q}\" matches several channels: {}",
                        hits.iter()
                            .take(8)
                            .map(|c| format!("#{}", c["name"].as_str().unwrap_or("")))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                }
            };
            let r = s.call("conversations.join", P::new().s("channel", &id))?;
            let conv = s.slim_conversation(&r["channel"]);
            (s, conv, "joined", r["channel"].clone())
        }
        "leave" | "archive" | "unarchive" => {
            need(1, "<chat>")?;
            let (s, chat) = find_chat(ctx, &args[0])?;
            let method = format!("conversations.{action}");
            s.call(&method, P::new().s("channel", &chat.conv.id))?;
            let done = match action {
                "leave" => "left",
                "archive" => "archived",
                _ => "unarchived",
            };
            (s, chat.conv, done, Value::Null)
        }
        "rename" => {
            need(2, "<chat> <new-name>")?;
            let (s, chat) = find_chat(ctx, &args[0])?;
            let r = s.call(
                "conversations.rename",
                P::new()
                    .s("channel", &chat.conv.id)
                    .s("name", args[1].trim_start_matches('#')),
            )?;
            let conv = s.slim_conversation(&r["channel"]);
            (s, conv, "renamed", r["channel"].clone())
        }
        "topic" | "purpose" => {
            // "" clears it, on purpose only
            need(2, "<chat> <text...> (\"\" clears it)")?;
            let (s, chat) = find_chat(ctx, &args[0])?;
            let text = args[1..].join(" ");
            let method = if action == "topic" {
                "conversations.setTopic"
            } else {
                "conversations.setPurpose"
            };
            s.call(
                method,
                P::new().s("channel", &chat.conv.id).s(action, &text),
            )?;
            (
                s,
                chat.conv,
                if action == "topic" {
                    "set the topic of"
                } else {
                    "set the purpose of"
                },
                json!(text),
            )
        }
        "invite" | "kick" => {
            need(2, "<chat> <person...>")?;
            let (s, chat) = find_chat(ctx, &args[0])?;
            let ids: Vec<String> = args[1..]
                .iter()
                .map(|p| s.resolve_user(p, true).map(|u| u.id))
                .collect::<Result<_>>()?;
            if action == "invite" {
                s.call(
                    "conversations.invite",
                    P::new()
                        .s("channel", &chat.conv.id)
                        .s("users", ids.join(",")),
                )?;
            } else {
                for id in &ids {
                    s.call(
                        "conversations.kick",
                        P::new().s("channel", &chat.conv.id).s("user", id),
                    )?;
                }
            }
            (
                s,
                chat.conv,
                if action == "invite" {
                    "invited to"
                } else {
                    "removed from"
                },
                json!(ids),
            )
        }
        other => bail!(
            "channel {other}? use: create, join, leave, archive, unarchive, rename, topic, purpose, invite, kick"
        ),
    };
    s.forget_conversations();
    Out::new(
        json!({"action": action, "chat": chat_json(&conv), "result": result}),
        format!("{msg} {}  {}\n", conv.name, conv.id),
    )
}

// ---- raw API ----

pub fn api(ctx: &Ctx, method: &str, kv: &[String]) -> Result<Out> {
    let mut p = P::new();
    for a in kv {
        let Some((k, v)) = a.split_once('=').filter(|(k, _)| !k.is_empty()) else {
            bail!("not key=value: {a}")
        };
        p = p.s(k, v);
    }
    let s = single(ctx)?;
    let r = match s.call_with(method, p, 1) {
        Ok(r) => r,
        Err(e) => {
            let api = e.downcast::<ApiError>()?;
            return Err(ApiFailure(api.response).into());
        }
    };
    let text = serde_json::to_string_pretty(&r)? + "\n";
    Out::new(r, text)
}

/// `api` printed Slack's error answer; exit 1 without another message.
#[derive(Debug)]
pub struct ApiFailure(pub Value);
impl std::fmt::Display for ApiFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "{}",
            serde_json::to_string_pretty(&self.0).unwrap_or_default()
        )
    }
}
impl std::error::Error for ApiFailure {}
