//! slack-cli: Slack from the terminal, as you, in every workspace you are signed in to on this
//! computer. It uses the session of a Slack app already signed in here, so it can do what you
//! can do in Slack: no app to install in the workspace, no scopes.

mod cmd;
mod leveldb;
mod mcp;
mod rtm;
mod session;
mod slack;
mod text;
mod tui;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use cmd::{Ctx, Out, ReadOpts};

const AFTER: &str = "\
<chat> is #channel, @person, a person's or channel's name (accents optional), a group's
members, \"me\" (your own DM), a channel id, or a Slack message link. Reading also takes any
unique part of a name; commands that send or change something need the whole name.
<message> is <chat> <ts>, or a message link; \"last\" as the ts is your newest message there.
In sent text, @Name of someone in the workspace becomes a mention; \"-\" reads the text from stdin.
Times: 30m, 2h, 1d, 14:30, \"tomorrow 9:00\", \"2026-11-10 08:00\".";

#[derive(Parser)]
#[command(name = "slack-cli", version, about = "Slack from the terminal, signed in as you", after_help = AFTER)]
pub struct Cli {
    /// Workspace: name, domain or id (needed for some commands when you are in several)
    #[arg(short = 'w', long = "workspace", global = true)]
    workspace: Option<String>,
    /// Print raw JSON results
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Where you are signed in, and to which workspaces
    #[command(alias = "workspaces")]
    Status,
    /// Open the Slack app to sign in to a workspace, and wait for it
    Login,

    // ---- reading ----
    /// Channels, DMs and groups, latest first (• unread, @N mentions)
    Chats {
        filter: Vec<String>,
        #[arg(short = 'n', long = "limit")]
        n: Option<usize>,
    },
    /// What is unread, mentions first, with the last messages
    Unread,
    /// Messages of a chat or thread, oldest first
    Read {
        chat: String,
        #[arg(short = 'n', long = "limit")]
        n: Option<usize>,
        /// The page before this message ts
        #[arg(long)]
        before: Option<String>,
        /// Everything since then: 2026-11-10, "2026-11-10 08:00", 7d, 12h
        #[arg(long)]
        since: Option<String>,
        /// The whole history
        #[arg(long)]
        all: bool,
        /// A thread: its parent and replies
        #[arg(long)]
        thread: Option<String>,
    },
    /// Slack search (in:#chan from:@name before:2026-11-01 has:link ...)
    Search {
        #[arg(required = true)]
        query: Vec<String>,
        #[arg(short = 'n', long = "limit")]
        n: Option<usize>,
    },
    /// Messages that mention you
    Mentions {
        #[arg(short = 'n', long = "limit")]
        n: Option<usize>,
    },
    /// Threads you follow, with their latest replies
    Threads {
        #[arg(short = 'n', long = "limit")]
        n: Option<usize>,
    },
    /// Print new messages as they come (Ctrl-C ends)
    Watch { chat: Option<String> },
    /// A chat's details: kind, members, topic, purpose
    Info { chat: String },
    /// A chat's members
    Members { chat: String },
    /// People in the workspace
    People { filter: Vec<String> },
    /// A person's profile, status and presence (default: you)
    Profile { who: Option<String> },
    /// The link to a message: <chat> <ts>
    Link {
        #[arg(required = true)]
        message: Vec<String>,
    },
    /// Save files of a message (<chat> <ts> or link) or files by id (F…)
    Download {
        #[arg(required = true)]
        what: Vec<String>,
        /// Directory to save into (default: here)
        #[arg(short = 'o', long = "out")]
        dir: Option<String>,
    },

    // ---- writing ----
    /// Send a message
    Send {
        chat: String,
        #[arg(required = true)]
        text: Vec<String>,
        /// Reply in this thread
        #[arg(long)]
        thread: Option<String>,
    },
    /// Reply in a message's thread: <chat> <ts> <text...> or <link> <text...>
    Reply {
        #[arg(required = true)]
        args: Vec<String>,
        /// Also send to the channel
        #[arg(long)]
        broadcast: bool,
    },
    /// Send files, with an optional message
    SendFile {
        chat: String,
        #[arg(required = true)]
        files: Vec<String>,
        #[arg(short = 'm', long = "message")]
        message: Option<String>,
        #[arg(long)]
        thread: Option<String>,
    },
    /// Change a message of yours: <message> <new text...>
    Edit {
        #[arg(required = true)]
        args: Vec<String>,
    },
    /// Delete a message of yours: <message>
    Delete {
        #[arg(required = true)]
        args: Vec<String>,
    },
    /// Add reactions: <message> <emoji...>
    React {
        #[arg(required = true)]
        args: Vec<String>,
    },
    /// Remove reactions: <message> <emoji...>
    Unreact {
        #[arg(required = true)]
        args: Vec<String>,
    },
    /// Pin a message: <message>
    Pin {
        #[arg(required = true)]
        args: Vec<String>,
    },
    /// Unpin a message: <message>
    Unpin {
        #[arg(required = true)]
        args: Vec<String>,
    },
    /// Pinned messages of a chat
    Pins { chat: String },
    /// Mark a chat read, up to its newest message or a ts
    MarkRead {
        #[arg(required = true)]
        args: Vec<String>,
    },
    /// Send a message later: <chat> <when> <text...>
    Schedule {
        chat: String,
        when: String,
        #[arg(required = true)]
        text: Vec<String>,
        #[arg(long)]
        thread: Option<String>,
    },
    /// Scheduled messages
    Scheduled,
    /// Cancel a scheduled message by id
    Unschedule { id: String },
    /// Drafts
    Drafts,
    /// Save a draft: <chat> <text...>
    Draft {
        chat: String,
        #[arg(required = true)]
        text: Vec<String>,
        #[arg(long)]
        thread: Option<String>,
    },
    /// Delete a draft by id
    DeleteDraft { id: String },

    // ---- you ----
    /// Set your status: <text...> [--emoji :x:] [--until 1h]
    SetStatus {
        text: Vec<String>,
        #[arg(long)]
        emoji: Option<String>,
        /// Clear it then: 30m, 2h, 17:00, ...
        #[arg(long = "until", alias = "for")]
        until: Option<String>,
    },
    /// Clear your status
    ClearStatus,
    /// Your presence, or set it: auto | away
    Presence { set: Option<String> },
    /// Notifications: dnd [info] | dnd on [30m|2h] | dnd off
    Dnd {
        action: Option<String>,
        minutes: Option<String>,
    },
    /// Saved for later: later [list|add|done|undone|remove] [<message>]
    Later {
        action: Option<String>,
        args: Vec<String>,
        /// With add: a due time
        #[arg(long)]
        due: Option<String>,
        /// With list: done items too
        #[arg(long)]
        all: bool,
    },
    /// Reminders: remind [list] | remind add <when> <text...> | remind done|delete <id>
    Remind {
        action: Option<String>,
        args: Vec<String>,
    },

    // ---- channels and people ----
    /// Open a DM (one person) or a group DM (several), optionally sending a message
    Dm {
        #[arg(required = true)]
        people: Vec<String>,
        #[arg(short = 'm', long = "message")]
        message: Option<String>,
    },
    /// channel create|join|leave|archive|unarchive|rename|topic|purpose|invite|kick ...
    Channel {
        action: String,
        args: Vec<String>,
        /// With create: a private channel
        #[arg(long)]
        private: bool,
    },

    // ---- tools ----
    /// Any Slack Web API method, as you (prints JSON)
    Api { method: String, params: Vec<String> },
    /// A terminal Slack client: chats, messages, live updates, sending
    Tui,
    /// An MCP server on stdio, for Claude and other agents
    Mcp,
}

/// Everything but reading: such commands name chats and people exactly.
fn changes_something(cmd: &Cmd) -> bool {
    !matches!(
        cmd,
        Cmd::Status
            | Cmd::Login
            | Cmd::Chats { .. }
            | Cmd::Unread
            | Cmd::Read { .. }
            | Cmd::Search { .. }
            | Cmd::Mentions { .. }
            | Cmd::Threads { .. }
            | Cmd::Watch { .. }
            | Cmd::Info { .. }
            | Cmd::Members { .. }
            | Cmd::People { .. }
            | Cmd::Profile { .. }
            | Cmd::Link { .. }
            | Cmd::Download { .. }
            | Cmd::Pins { .. }
            | Cmd::Scheduled
            | Cmd::Drafts
            | Cmd::Tui
            | Cmd::Mcp
    )
}

/// Commands with one result (everything but login, watch, tui, mcp).
pub fn run_out(cli: &Cli) -> Result<Out> {
    let ctx = Ctx {
        workspace: cli.workspace.clone(),
        strict: changes_something(&cli.cmd),
    };
    let c = &ctx;
    fn opt(s: &Option<String>) -> Option<&str> {
        s.as_deref()
    }
    match &cli.cmd {
        Cmd::Status => cmd::status(),
        Cmd::Chats { filter, n } => cmd::chats(c, &filter.join(" "), *n),
        Cmd::Unread => cmd::unread(c),
        Cmd::Read {
            chat,
            n,
            before,
            since,
            all,
            thread,
        } => cmd::read(
            c,
            chat,
            &ReadOpts {
                n: *n,
                before: before.clone(),
                since: since.clone(),
                all: *all,
                thread: thread.clone(),
            },
        ),
        Cmd::Search { query, n } => cmd::search(c, &query.join(" "), *n),
        Cmd::Mentions { n } => cmd::mentions(c, *n),
        Cmd::Threads { n } => cmd::threads(c, *n),
        Cmd::Info { chat } => cmd::info(c, chat),
        Cmd::Members { chat } => cmd::members(c, chat),
        Cmd::People { filter } => cmd::people(c, &filter.join(" ")),
        Cmd::Profile { who } => cmd::profile(c, opt(who)),
        Cmd::Link { message } => cmd::link(c, message),
        Cmd::Download { what, dir } => cmd::download(c, what, opt(dir)),
        Cmd::Send { chat, text, thread } => cmd::send(c, chat, text, opt(thread)),
        Cmd::Reply { args, broadcast } => cmd::reply(c, args, *broadcast),
        Cmd::SendFile {
            chat,
            files,
            message,
            thread,
        } => cmd::send_file(c, chat, files, opt(message), opt(thread)),
        Cmd::Edit { args } => cmd::edit(c, args),
        Cmd::Delete { args } => cmd::delete(c, args),
        Cmd::React { args } => cmd::react(c, args, false),
        Cmd::Unreact { args } => cmd::react(c, args, true),
        Cmd::Pin { args } => cmd::pin(c, args, false),
        Cmd::Unpin { args } => cmd::pin(c, args, true),
        Cmd::Pins { chat } => cmd::pins(c, chat),
        Cmd::MarkRead { args } => cmd::mark_read(c, args),
        Cmd::Schedule {
            chat,
            when,
            text,
            thread,
        } => cmd::schedule(c, chat, when, text, opt(thread)),
        Cmd::Scheduled => cmd::drafts(c, true),
        Cmd::Unschedule { id } | Cmd::DeleteDraft { id } => cmd::delete_draft(c, id),
        Cmd::Drafts => cmd::drafts(c, false),
        Cmd::Draft { chat, text, thread } => cmd::draft(c, chat, text, opt(thread)),
        Cmd::SetStatus { text, emoji, until } => {
            if text.is_empty() && emoji.is_none() {
                bail!(
                    "usage: slack-cli set-status <text...> [--emoji :x:] [--until 1h]  (clear-status clears it)"
                );
            }
            cmd::set_status(c, text, opt(emoji), opt(until))
        }
        Cmd::ClearStatus => cmd::set_status(c, &[], None, None),
        Cmd::Presence { set } => cmd::presence(c, opt(set)),
        Cmd::Dnd { action, minutes } => cmd::dnd(c, opt(action), opt(minutes)),
        Cmd::Later {
            action,
            args,
            due,
            all,
        } => cmd::later(c, action.as_deref().unwrap_or("list"), args, opt(due), *all),
        Cmd::Remind { action, args } => cmd::remind(c, action.as_deref().unwrap_or("list"), args),
        Cmd::Dm { people, message } => cmd::open(c, people, opt(message)),
        Cmd::Channel {
            action,
            args,
            private,
        } => cmd::channel(c, action, args, *private),
        Cmd::Api { method, params } => cmd::api(c, method, params),
        Cmd::Login | Cmd::Watch { .. } | Cmd::Tui | Cmd::Mcp => {
            bail!("this command does not return one result")
        }
    }
}

fn login() -> Result<()> {
    let before: Vec<String> = session::workspaces().0.into_iter().map(|w| w.id).collect();
    let home = session::home();
    let candidates = [
        "slack-desktop".to_string(),
        home.join(".local/share/slack-desktop/slack")
            .to_string_lossy()
            .into_owned(),
        "/usr/lib/slack/slack".into(),
        "/snap/bin/slack".into(),
        "slack".into(),
    ];
    // The Slack app opens the sign-in in the browser and comes back through a slack:// link;
    // "Add workspaces" in its menu adds more.
    let started = candidates.iter().any(|c| {
        std::process::Command::new(c)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .is_ok()
    });
    if !started {
        println!(
            "(the Slack app is not installed: unpack slack.com's .deb into ~/.local/share/slack-desktop)"
        );
    }
    println!("Sign in to the workspace in the Slack window.");
    println!("Waiting for a new workspace (Ctrl-C to stop)...");
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3));
        let added: Vec<session::Workspace> = session::workspaces()
            .0
            .into_iter()
            .filter(|w| !before.contains(&w.id))
            .collect();
        if !added.is_empty() {
            for w in added {
                println!(
                    "signed in: {} ({}.slack.com) [{}]",
                    w.name, w.domain, w.source
                );
            }
            return Ok(());
        }
    }
}

fn watch(ctx: &Ctx, chat: Option<&str>, json: bool) -> Result<()> {
    let (list, only) = match chat {
        Some(q) => {
            let (s, c) = cmd::find_chat(ctx, q)?;
            (vec![s], Some(c.conv))
        }
        None => (slack::open_workspaces(ctx.workspace.as_deref())?, None),
    };
    let multi = list.len() > 1;
    let handles: Vec<_> = list
        .into_iter()
        .map(|s| {
            let only = only.clone();
            std::thread::spawn(move || -> Result<()> {
                let team = s.team_name().to_string();
                let what = only
                    .as_ref()
                    .map_or("all chats".to_string(), |c| c.name.clone());
                rtm::events(
                    &s,
                    |e| {
                        if !rtm::is_new_message(e) {
                            return true;
                        }
                        let ch = e["channel"].as_str().unwrap_or("");
                        if only.as_ref().is_some_and(|c| c.id != ch) {
                            return true;
                        }
                        let m = s.normalize(e);
                        let name = s.conversation_info(ch).name;
                        if json {
                            let mut v = m.clone();
                            v["workspace"] = serde_json::json!(team);
                            v["chat"] = serde_json::json!({"id": ch, "name": name});
                            println!("{v}");
                        } else {
                            let thread = e["thread_ts"]
                                .as_str()
                                .filter(|t| Some(*t) != e["ts"].as_str());
                            println!(
                                "{}   [{name}{}{}]",
                                cmd::line(&m, ""),
                                thread.map(|t| format!(", thread {t}")).unwrap_or_default(),
                                if multi {
                                    format!(", {team}")
                                } else {
                                    String::new()
                                }
                            );
                        }
                        true
                    },
                    |st| {
                        if json {
                            return;
                        }
                        match st {
                            rtm::Status::Connected => eprintln!("watching {what} in {team}"),
                            rtm::Status::Dropped => {
                                eprintln!("(connection to {team} dropped; reconnecting)")
                            }
                        }
                    },
                )
            })
        })
        .collect();
    for h in handles {
        h.join()
            .map_err(|_| anyhow::anyhow!("watch thread failed"))??;
    }
    Ok(())
}

fn main() {
    let cli = Cli::parse();
    let ctx = Ctx {
        workspace: cli.workspace.clone(),
        strict: changes_something(&cli.cmd),
    };
    let result = match &cli.cmd {
        Cmd::Login => login(),
        Cmd::Watch { chat } => watch(&ctx, chat.as_deref(), cli.json),
        Cmd::Tui => tui::run(&ctx),
        Cmd::Mcp => mcp::serve(),
        _ => run_out(&cli).map(|out| {
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&out.json).unwrap_or_default()
                );
            } else {
                print!("{}", out.text);
            }
        }),
    };
    if let Err(e) = result {
        if let Some(f) = e.downcast_ref::<cmd::ApiFailure>() {
            println!("{f}");
        } else {
            eprintln!("slack-cli: {e:#}");
        }
        std::process::exit(1);
    }
}
