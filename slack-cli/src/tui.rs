//! A terminal Slack client: chats on the left, messages on the right, a line to type in.
//! Live updates come from the real-time websocket on a second thread.
//!
//! Keys: Tab moves from the chats to the input to the messages. In chats: ↑↓/jk, Enter opens,
//! / filters. In messages: ↑↓/jk select, t opens the thread, r reacts, e edits, d deletes,
//! y copies the link, Esc leaves a thread. Typing in the input and Enter sends (into the
//! open thread when one is open). Ctrl-R reloads, q or Ctrl-C quits.

use crate::cmd::Ctx;
use crate::slack::{Conv, P, Slack};
use crate::text::{fold, when};
use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::mpsc;
use std::time::Duration;
use unicode_width::UnicodeWidthChar;

#[derive(PartialEq, Clone, Copy, Debug)]
pub enum Focus {
    Chats,
    Messages,
    Input,
}

#[derive(PartialEq, Clone, Debug)]
pub enum Prompt {
    None,
    Filter,
    React,
    Edit(String),
    ConfirmDelete(String),
}

pub struct ChatRow {
    pub conv: Conv,
    pub latest: String,
    pub unread: bool,
    pub mentions: u64,
}

pub struct App {
    pub team: String,
    pub chats: Vec<ChatRow>,
    pub chat_state: ListState,
    pub filter: String,
    pub open: Option<Conv>,
    pub thread: Option<String>,
    pub messages: Vec<Value>,
    pub msg_state: ListState,
    pub focus: Focus,
    pub prompt: Prompt,
    pub input: Vec<char>,
    pub cursor: usize,
    pub status: String,
    pub quit: bool,
}

impl App {
    pub fn new(team: &str) -> App {
        App {
            team: team.into(),
            chats: Vec::new(),
            chat_state: ListState::default(),
            filter: String::new(),
            open: None,
            thread: None,
            messages: Vec::new(),
            msg_state: ListState::default(),
            focus: Focus::Chats,
            prompt: Prompt::None,
            input: Vec::new(),
            cursor: 0,
            status: "Tab: chats / input / messages   Enter: open   t: thread   r: react   q: quit"
                .into(),
            quit: false,
        }
    }

    pub fn visible_chats(&self) -> Vec<usize> {
        let f = fold(&self.filter);
        (0..self.chats.len())
            .filter(|&i| f.is_empty() || fold(&self.chats[i].conv.name).contains(&f))
            .collect()
    }

    fn selected_chat(&self) -> Option<&ChatRow> {
        let vis = self.visible_chats();
        self.chat_state
            .selected()
            .and_then(|i| vis.get(i))
            .map(|&i| &self.chats[i])
    }

    fn selected_message(&self) -> Option<&Value> {
        self.msg_state.selected().and_then(|i| self.messages.get(i))
    }

    fn move_sel(state: &mut ListState, len: usize, delta: i64) {
        if len == 0 {
            state.select(None);
            return;
        }
        let cur = state.selected().unwrap_or(0) as i64;
        state.select(Some((cur + delta).clamp(0, len as i64 - 1) as usize));
    }

    fn input_text(&self) -> String {
        self.input.iter().collect()
    }

    fn set_input(&mut self, s: &str) {
        self.input = s.chars().collect();
        self.cursor = self.input.len();
    }
}

// ---- loading ----

fn load_chats(s: &Slack, app: &mut App) -> Result<()> {
    let convs = s.conversations()?;
    let counts = s
        .call(
            "client.counts",
            P::new()
                .s("thread_counts_by_channel", true)
                .s("org_wide_aware", true),
        )
        .unwrap_or_default();
    let mut by_id: HashMap<String, Value> = HashMap::new();
    for k in ["channels", "mpims", "ims"] {
        for x in counts[k].as_array().into_iter().flatten() {
            by_id.insert(x["id"].as_str().unwrap_or("").into(), x.clone());
        }
    }
    let selected = app.selected_chat().map(|c| c.conv.id.clone());
    app.chats = convs
        .into_iter()
        .map(|conv| {
            let k = by_id.get(&conv.id);
            ChatRow {
                latest: k
                    .and_then(|k| k["latest"].as_str())
                    .unwrap_or("0")
                    .to_string(),
                unread: k.and_then(|k| k["has_unreads"].as_bool()).unwrap_or(false),
                mentions: k.and_then(|k| k["mention_count"].as_u64()).unwrap_or(0),
                conv,
            }
        })
        .collect();
    sort_chats(app);
    reselect(app, selected);
    Ok(())
}

fn sort_chats(app: &mut App) {
    let key = |c: &ChatRow| c.latest.parse::<f64>().unwrap_or(0.0);
    app.chats.sort_by(|a, b| key(b).total_cmp(&key(a)));
}

fn reselect(app: &mut App, id: Option<String>) {
    let vis = app.visible_chats();
    let pos = id.and_then(|id| vis.iter().position(|&i| app.chats[i].conv.id == id));
    app.chat_state
        .select(pos.or(if vis.is_empty() { None } else { Some(0) }));
}

fn load_messages(s: &Slack, app: &mut App) -> Result<()> {
    let Some(conv) = app.open.clone() else {
        return Ok(());
    };
    let (msgs, _) = s.history(&conv.id, 60, None, None, false, app.thread.as_deref())?;
    app.messages = msgs;
    app.msg_state.select(app.messages.len().checked_sub(1));
    Ok(())
}

fn open_selected(s: &Slack, app: &mut App) -> Result<()> {
    let Some(row) = app.selected_chat() else {
        return Ok(());
    };
    let conv = row.conv.clone();
    app.open = Some(conv.clone());
    app.thread = None;
    load_messages(s, app)?;
    if let Some(r) = app.chats.iter_mut().find(|r| r.conv.id == conv.id) {
        r.unread = false;
        r.mentions = 0;
    }
    app.focus = Focus::Input;
    app.status = format!(
        "{}: type and Enter to send; Tab to pick a message",
        conv.name
    );
    Ok(())
}

// ---- actions ----

fn send_input(s: &Slack, app: &mut App) -> Result<()> {
    let text = app.input_text();
    if text.trim().is_empty() {
        return Ok(());
    }
    let Some(conv) = app.open.clone() else {
        app.status = "open a chat first (Tab, then Enter)".into();
        return Ok(());
    };
    s.call(
        "chat.postMessage",
        P::new()
            .s("channel", &conv.id)
            .s("text", s.markup(&text))
            .o("thread_ts", app.thread.clone()),
    )?;
    app.set_input("");
    load_messages(s, app)?;
    app.status = format!("sent to {}", conv.name);
    Ok(())
}

fn apply_prompt(s: &Slack, app: &mut App) -> Result<()> {
    let text = app.input_text();
    let prompt = std::mem::replace(&mut app.prompt, Prompt::None);
    app.set_input("");
    let conv = app.open.clone();
    match prompt {
        Prompt::Filter => {
            app.filter = text;
            reselect(app, None);
            app.focus = Focus::Chats;
        }
        Prompt::React => {
            if let (Some(c), Some(ts)) = (
                conv,
                app.selected_message()
                    .and_then(|m| m["ts"].as_str())
                    .map(str::to_string),
            ) {
                let name = text.trim().trim_matches(':').to_string();
                if !name.is_empty() {
                    s.call(
                        "reactions.add",
                        P::new()
                            .s("channel", &c.id)
                            .s("timestamp", &ts)
                            .s("name", &name),
                    )?;
                    app.status = format!("reacted :{name}:");
                    reload_keep(s, app)?;
                }
            }
            app.focus = Focus::Messages;
        }
        Prompt::Edit(ts) => {
            if let Some(c) = conv
                && !text.trim().is_empty()
            {
                s.call(
                    "chat.update",
                    P::new()
                        .s("channel", &c.id)
                        .s("ts", &ts)
                        .s("text", s.markup(&text)),
                )?;
                app.status = "edited".into();
                reload_keep(s, app)?;
            }
            app.focus = Focus::Messages;
        }
        Prompt::ConfirmDelete(_) | Prompt::None => {}
    }
    Ok(())
}

fn reload_keep(s: &Slack, app: &mut App) -> Result<()> {
    let sel = app.msg_state.selected();
    load_messages(s, app)?;
    if let Some(i) = sel {
        app.msg_state
            .select(Some(i.min(app.messages.len().saturating_sub(1))));
    }
    Ok(())
}

pub fn on_key(s: &Slack, app: &mut App, k: KeyEvent) -> Result<()> {
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    if ctrl && k.code == KeyCode::Char('c') {
        app.quit = true;
        return Ok(());
    }
    let n_chats = app.visible_chats().len();
    if ctrl && k.code == KeyCode::Char('r') {
        load_chats(s, app)?;
        reload_keep(s, app)?;
        app.status = "reloaded".into();
        return Ok(());
    }
    if let Prompt::ConfirmDelete(ts) = app.prompt.clone() {
        app.prompt = Prompt::None;
        if k.code == KeyCode::Char('y')
            && let Some(c) = app.open.clone()
        {
            s.call("chat.delete", P::new().s("channel", &c.id).s("ts", &ts))?;
            app.status = "deleted".into();
            reload_keep(s, app)?;
        } else {
            app.status = "not deleted".into();
        }
        return Ok(());
    }
    if k.code == KeyCode::Tab || k.code == KeyCode::BackTab {
        app.prompt = Prompt::None;
        let order = [Focus::Chats, Focus::Input, Focus::Messages];
        let i = order.iter().position(|f| *f == app.focus).unwrap_or(0);
        let step = if k.code == KeyCode::Tab { 1 } else { 2 };
        app.focus = order[(i + step) % 3];
        return Ok(());
    }
    match app.focus {
        Focus::Input => match k.code {
            KeyCode::Enter => {
                if app.prompt == Prompt::None {
                    send_input(s, app)?;
                } else {
                    apply_prompt(s, app)?;
                }
            }
            KeyCode::Esc => {
                if app.prompt != Prompt::None {
                    app.prompt = Prompt::None;
                    app.set_input("");
                    app.focus = Focus::Messages;
                } else {
                    app.focus = Focus::Chats;
                }
            }
            KeyCode::Char(c) => {
                app.input.insert(app.cursor, c);
                app.cursor += 1;
            }
            KeyCode::Backspace if app.cursor > 0 => {
                app.cursor -= 1;
                app.input.remove(app.cursor);
            }
            KeyCode::Delete if app.cursor < app.input.len() => {
                app.input.remove(app.cursor);
            }
            KeyCode::Left => app.cursor = app.cursor.saturating_sub(1),
            KeyCode::Right => app.cursor = (app.cursor + 1).min(app.input.len()),
            KeyCode::Home => app.cursor = 0,
            KeyCode::End => app.cursor = app.input.len(),
            _ => {}
        },
        Focus::Chats => match k.code {
            KeyCode::Char('q') => app.quit = true,
            KeyCode::Up | KeyCode::Char('k') => App::move_sel(&mut app.chat_state, n_chats, -1),
            KeyCode::Down | KeyCode::Char('j') => App::move_sel(&mut app.chat_state, n_chats, 1),
            KeyCode::PageUp => App::move_sel(&mut app.chat_state, n_chats, -10),
            KeyCode::PageDown => App::move_sel(&mut app.chat_state, n_chats, 10),
            KeyCode::Enter => open_selected(s, app)?,
            KeyCode::Char('/') => {
                app.prompt = Prompt::Filter;
                let f = app.filter.clone();
                app.set_input(&f);
                app.focus = Focus::Input;
            }
            KeyCode::Esc => {
                app.filter.clear();
                reselect(app, None);
            }
            _ => {}
        },
        Focus::Messages => match k.code {
            KeyCode::Char('q') => app.quit = true,
            KeyCode::Up | KeyCode::Char('k') => {
                App::move_sel(&mut app.msg_state, app.messages.len(), -1)
            }
            KeyCode::Down | KeyCode::Char('j') => {
                App::move_sel(&mut app.msg_state, app.messages.len(), 1)
            }
            KeyCode::PageUp => App::move_sel(&mut app.msg_state, app.messages.len(), -10),
            KeyCode::PageDown => App::move_sel(&mut app.msg_state, app.messages.len(), 10),
            KeyCode::Char('t') | KeyCode::Enter => {
                if app.thread.is_none()
                    && let Some(ts) = app
                        .selected_message()
                        .and_then(|m| m["ts"].as_str())
                        .map(str::to_string)
                {
                    app.thread = Some(ts);
                    load_messages(s, app)?;
                    app.msg_state.select(Some(0));
                    app.status = "in the thread: Enter in the input replies; Esc goes back".into();
                }
            }
            KeyCode::Esc if app.thread.is_some() => {
                let root = app.thread.take();
                load_messages(s, app)?;
                let pos = app
                    .messages
                    .iter()
                    .position(|m| m["ts"].as_str() == root.as_deref());
                app.msg_state
                    .select(pos.or(app.messages.len().checked_sub(1)));
                app.status = "back in the chat".into();
            }
            KeyCode::Char('r') if app.selected_message().is_some() => {
                app.prompt = Prompt::React;
                app.set_input("");
                app.focus = Focus::Input;
            }
            KeyCode::Char('e') => {
                if let Some(m) = app.selected_message().filter(|m| m["from"] == "me") {
                    let ts = m["ts"].as_str().unwrap_or("").to_string();
                    let text = m["text"].as_str().unwrap_or("").to_string();
                    app.prompt = Prompt::Edit(ts);
                    app.set_input(&text);
                    app.focus = Focus::Input;
                } else {
                    app.status = "only your own messages can be edited".into();
                }
            }
            KeyCode::Char('d') => {
                if let Some(m) = app.selected_message().filter(|m| m["from"] == "me") {
                    app.prompt = Prompt::ConfirmDelete(m["ts"].as_str().unwrap_or("").into());
                    app.status = "delete this message? y / n".into();
                } else {
                    app.status = "only your own messages can be deleted".into();
                }
            }
            KeyCode::Char('y') => {
                if let (Some(c), Some(ts)) = (
                    app.open.clone(),
                    app.selected_message().and_then(|m| m["ts"].as_str()),
                ) {
                    app.status = s.permalink(&c.id, ts).unwrap_or_else(|| "no link".into());
                }
            }
            _ => {}
        },
    }
    Ok(())
}

/// A real-time event: new messages land in the open chat or mark others unread.
pub fn on_event(s: &Slack, app: &mut App, e: &Value) {
    let ch = e["channel"].as_str().unwrap_or("");
    match e["type"].as_str() {
        Some("message") => {
            let st = e["subtype"].as_str();
            let changed = matches!(st, Some("message_changed") | Some("message_deleted"));
            if !crate::rtm::is_new_message(e) && !changed {
                return;
            }
            let open = app.open.as_ref().is_some_and(|c| c.id == ch);
            if open {
                let follow = app
                    .msg_state
                    .selected()
                    .is_none_or(|i| i + 1 >= app.messages.len());
                let in_view = match (&app.thread, e["thread_ts"].as_str()) {
                    (Some(t), Some(et)) => t == et,
                    (Some(_), None) => false,
                    (None, Some(et)) => {
                        Some(et) == e["ts"].as_str() || e["subtype"] == "thread_broadcast"
                    }
                    (None, None) => true,
                };
                if changed {
                    let _ = reload_keep(s, app);
                } else if in_view {
                    app.messages.push(s.normalize(e));
                    if follow {
                        app.msg_state.select(Some(app.messages.len() - 1));
                    }
                } else if let Some(root) = app
                    .messages
                    .iter_mut()
                    .find(|m| m["ts"].as_str() == e["thread_ts"].as_str())
                {
                    root["replies"] = serde_json::json!(root["replies"].as_u64().unwrap_or(0) + 1);
                }
            }
            if changed {
                return;
            }
            let sel = app.selected_chat().map(|c| c.conv.id.clone());
            match app.chats.iter_mut().find(|r| r.conv.id == ch) {
                Some(r) => {
                    r.latest = e["ts"].as_str().unwrap_or("0").into();
                    if !open && e["user"].as_str() != Some(s.me()) {
                        r.unread = true;
                        if e["text"]
                            .as_str()
                            .is_some_and(|t| t.contains(&format!("<@{}>", s.me())))
                        {
                            r.mentions += 1;
                        }
                    }
                }
                None => app.chats.push(ChatRow {
                    conv: s.conversation_info(ch),
                    latest: e["ts"].as_str().unwrap_or("0").into(),
                    unread: true,
                    mentions: 0,
                }),
            }
            sort_chats(app);
            reselect(app, sel);
        }
        Some("reaction_added") | Some("reaction_removed")
            if app
                .open
                .as_ref()
                .is_some_and(|c| Some(c.id.as_str()) == e["item"]["channel"].as_str()) =>
        {
            let _ = reload_keep(s, app);
        }
        _ => {}
    }
}

// ---- drawing ----

/// Wrap text to a display width (wide characters count two).
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut out = Vec::new();
    for para in text.split('\n') {
        let mut cur = String::new();
        let mut w = 0;
        for word in para.split_inclusive(' ') {
            let ww: usize = word.chars().map(|c| c.width().unwrap_or(0)).sum();
            if w + ww > width && !cur.is_empty() {
                out.push(cur.trim_end().to_string());
                cur.clear();
                w = 0;
            }
            if ww > width {
                for c in word.chars() {
                    let cw = c.width().unwrap_or(0);
                    if w + cw > width {
                        out.push(std::mem::take(&mut cur));
                        w = 0;
                    }
                    cur.push(c);
                    w += cw;
                }
            } else {
                cur.push_str(word);
                w += ww;
            }
        }
        out.push(cur.trim_end().to_string());
    }
    out
}

fn message_item(m: &Value, width: usize, in_thread_root: bool) -> ListItem<'static> {
    let s = |k: &str| m[k].as_str().unwrap_or("").to_string();
    let from = if s("fromName").is_empty() {
        s("from")
    } else {
        s("fromName")
    };
    let mut head = vec![
        Span::styled(
            when(m["time"].as_str()),
            Style::default().fg(Color::DarkGray),
        ),
        Span::raw("  "),
        Span::styled(
            from,
            Style::default()
                .fg(if m["from"] == "me" {
                    Color::Green
                } else {
                    Color::Cyan
                })
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if m["edited"].as_bool() == Some(true) {
        head.push(Span::styled(
            " (edited)",
            Style::default().fg(Color::DarkGray),
        ));
    }
    if in_thread_root {
        head.push(Span::styled("  thread", Style::default().fg(Color::Yellow)));
    }
    let mut lines = vec![Line::from(head)];
    let mut body = s("text");
    for f in m["files"].as_array().into_iter().flatten() {
        body.push_str(&format!("\n[file: {}]", f["name"].as_str().unwrap_or("")));
    }
    if body.is_empty()
        && let Some(st) = m["subtype"].as_str()
    {
        body = format!("[{st}]");
    }
    for l in wrap(&body, width.saturating_sub(2)) {
        lines.push(Line::from(format!("  {l}")));
    }
    let mut extra = Vec::new();
    if let Some(n) = m["replies"].as_u64() {
        extra.push(Span::styled(
            format!("  {n} replies (t)"),
            Style::default().fg(Color::Yellow),
        ));
    }
    if let Some(r) = m["reactions"].as_array() {
        let r: Vec<&str> = r.iter().filter_map(|x| x.as_str()).collect();
        extra.push(Span::styled(
            format!("  {}", r.join("  ")),
            Style::default().fg(Color::Magenta),
        ));
    }
    if !extra.is_empty() {
        lines.push(Line::from(extra));
    }
    lines.push(Line::from(""));
    ListItem::new(lines)
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(5),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .split(f.area());
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(28), Constraint::Percentage(72)])
        .split(rows[0]);
    let border =
        |focus: bool| Style::default().fg(if focus { Color::Cyan } else { Color::DarkGray });

    // chats
    let vis = app.visible_chats();
    let items: Vec<ListItem> = vis
        .iter()
        .map(|&i| {
            let r = &app.chats[i];
            let mark = match (r.unread, r.mentions) {
                (_, m) if m > 0 => Span::styled(
                    format!("@{m} "),
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                ),
                (true, _) => Span::styled("•  ", Style::default().fg(Color::Yellow)),
                _ => Span::raw("   "),
            };
            let style = if r.unread {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let open = app.open.as_ref().is_some_and(|c| c.id == r.conv.id);
            ListItem::new(Line::from(vec![
                mark,
                Span::styled(
                    r.conv.name.clone(),
                    if open { style.fg(Color::Green) } else { style },
                ),
            ]))
        })
        .collect();
    let title = if app.filter.is_empty() {
        format!(" {} ", app.team)
    } else {
        format!(" {} /{} ", app.team, app.filter)
    };
    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(title)
                .border_style(border(app.focus == Focus::Chats)),
        )
        .highlight_style(Style::default().bg(Color::Rgb(40, 60, 90)));
    f.render_stateful_widget(list, cols[0], &mut app.chat_state);

    // messages
    let width = cols[1].width.saturating_sub(2) as usize;
    let items: Vec<ListItem> = app
        .messages
        .iter()
        .map(|m| message_item(m, width, app.thread.as_deref() == m["ts"].as_str()))
        .collect();
    let title = match (&app.open, &app.thread) {
        (Some(c), Some(t)) => format!(" {} › thread {t} (Esc back) ", c.name),
        (Some(c), None) => format!(
            " {} {}",
            c.name,
            c.topic
                .as_deref()
                .map(|t| format!("· {} ", t.replace('\n', " ")))
                .unwrap_or_default()
        ),
        _ => " pick a chat ".into(),
    };
    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(title)
                .border_style(border(app.focus == Focus::Messages)),
        )
        .highlight_style(if app.focus == Focus::Messages {
            Style::default().bg(Color::Rgb(35, 45, 60))
        } else {
            Style::default()
        });
    f.render_stateful_widget(list, cols[1], &mut app.msg_state);

    // input
    let label = match &app.prompt {
        Prompt::Filter => " filter chats ".to_string(),
        Prompt::React => " emoji (e.g. +1, heart) ".to_string(),
        Prompt::Edit(_) => " edit message ".to_string(),
        _ => match (&app.open, &app.thread) {
            (Some(c), Some(_)) => format!(" reply in thread · {} ", c.name),
            (Some(c), None) => format!(" message {} ", c.name),
            _ => " message ".to_string(),
        },
    };
    // pasted line breaks stay in the message; here they show as ↵ on one line
    let shown = |c: &char| if *c == '\n' { '↵' } else { *c };
    let text: String = app.input.iter().map(shown).collect();
    let inner_w = rows[1].width.saturating_sub(2) as usize;
    let before: usize = app.input[..app.cursor]
        .iter()
        .map(|c| shown(c).width().unwrap_or(0))
        .sum();
    let scroll = before.saturating_sub(inner_w.saturating_sub(1));
    let input = Paragraph::new(text).scroll((0, scroll as u16)).block(
        Block::default()
            .borders(Borders::ALL)
            .title(label)
            .border_style(border(app.focus == Focus::Input)),
    );
    f.render_widget(input, rows[1]);
    if app.focus == Focus::Input {
        f.set_cursor_position((rows[1].x + 1 + (before - scroll) as u16, rows[1].y + 1));
    }
    f.render_widget(
        Paragraph::new(app.status.clone()).style(Style::default().fg(Color::DarkGray)),
        rows[2],
    );
}

pub fn run(ctx: &Ctx) -> Result<()> {
    let list = crate::slack::open_workspaces(ctx.workspace.as_deref())?;
    if list.len() > 1 && ctx.workspace.is_none() {
        eprintln!(
            "(several workspaces; showing {}; -w picks another)",
            list[0].team_name()
        );
    }
    let s = list.into_iter().next().expect("one workspace");
    let mut app = App::new(s.team_name());
    load_chats(&s, &mut app)?;

    let (tx, rx) = mpsc::channel::<Value>();
    let ws = s.ws.clone();
    std::thread::spawn(move || {
        let live = Slack::new(ws);
        let _ = crate::rtm::events(&live, |e| tx.send(e.clone()).is_ok(), |_| {});
    });

    let mut term = ratatui::init();
    // a paste arrives whole, so its line breaks do not press Enter (send) once per line
    let _ = crossterm::execute!(std::io::stdout(), event::EnableBracketedPaste);
    let result = (|| -> Result<()> {
        while !app.quit {
            term.draw(|f| draw(f, &mut app))?;
            if event::poll(Duration::from_millis(200))? {
                let r = match event::read()? {
                    Event::Key(k) if k.kind == KeyEventKind::Press => on_key(&s, &mut app, k),
                    Event::Paste(text) => {
                        on_paste(&mut app, &text);
                        Ok(())
                    }
                    _ => Ok(()),
                };
                if let Err(e) = r {
                    app.status = format!("error: {e:#}");
                }
            }
            while let Ok(e) = rx.try_recv() {
                on_event(&s, &mut app, &e);
            }
        }
        Ok(())
    })();
    let _ = crossterm::execute!(std::io::stdout(), event::DisableBracketedPaste);
    ratatui::restore();
    result
}

/// Pasted text goes into the input as it is, line breaks included; nothing is sent.
pub fn on_paste(app: &mut App, text: &str) {
    if app.focus != Focus::Input {
        return;
    }
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    // a filter or emoji is one line
    let one_line = matches!(app.prompt, Prompt::Filter | Prompt::React);
    for c in text.chars() {
        let c = if one_line && c == '\n' { ' ' } else { c };
        if c == '\n' || !c.is_control() {
            app.input.insert(app.cursor, c);
            app.cursor += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use serde_json::json;

    fn fake_slack() -> Slack {
        Slack::new(crate::session::Workspace {
            id: "T1".into(),
            name: "Test".into(),
            domain: "t".into(),
            url: "http://127.0.0.1:9/".into(),
            user_id: "UME".into(),
            token: "x".into(),
            cookie: "d=x".into(),
            source: "test",
        })
    }

    fn conv(id: &str, name: &str) -> Conv {
        Conv {
            id: id.into(),
            kind: "channel".into(),
            name: name.into(),
            user_id: None,
            topic: None,
        }
    }

    #[test]
    fn wraps_by_display_width() {
        assert_eq!(wrap("một hai ba bốn", 8), vec!["một hai", "ba bốn"]);
        assert_eq!(wrap("日本語日本語", 8), vec!["日本語日", "本語"]);
    }

    #[test]
    fn draws_chats_messages_and_live_updates() {
        let s = fake_slack();
        let mut app = App::new("Test");
        app.chats = vec![
            ChatRow {
                conv: conv("C1", "#general"),
                latest: "2".into(),
                unread: false,
                mentions: 0,
            },
            ChatRow {
                conv: conv("C2", "#random"),
                latest: "1".into(),
                unread: false,
                mentions: 0,
            },
        ];
        app.chat_state.select(Some(0));
        app.open = Some(conv("C1", "#general"));
        app.messages = vec![
            json!({"ts": "1.1", "time": "2026-12-07T01:00:00.000Z", "from": "me", "fromName": "me", "text": "xin chào", "replies": 2}),
        ];
        app.msg_state.select(Some(0));
        // A message from someone in #random: it moves up and is marked unread.
        on_event(
            &s,
            &mut app,
            &json!({"type": "message", "channel": "C2", "user": "U2", "username": "x", "text": "hi <@UME>", "ts": "3.0"}),
        );
        assert_eq!(app.chats[0].conv.id, "C2");
        assert!(app.chats[0].unread);
        assert_eq!(app.chats[0].mentions, 1);
        // Selection stays on #general.
        assert_eq!(app.selected_chat().unwrap().conv.id, "C1");
        // A reply in the open chat's thread bumps the root's reply count.
        on_event(
            &s,
            &mut app,
            &json!({"type": "message", "channel": "C1", "user": "UME", "text": "r", "ts": "4.0", "thread_ts": "1.1"}),
        );
        assert_eq!(app.messages.len(), 1);
        assert_eq!(app.messages[0]["replies"], 3);

        let mut term = Terminal::new(TestBackend::new(80, 16)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let screen: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        for want in [
            "#general",
            "#random",
            "xin chào",
            "3 replies",
            "message #general",
        ] {
            assert!(screen.contains(want), "{want} missing from the screen");
        }
    }

    #[test]
    fn typing_vietnamese_and_tab_focus() {
        let s = fake_slack();
        let mut app = App::new("Test");
        app.focus = Focus::Input;
        for c in "chào".chars() {
            on_key(
                &s,
                &mut app,
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
            )
            .unwrap();
        }
        on_key(
            &s,
            &mut app,
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
        )
        .unwrap();
        on_key(
            &s,
            &mut app,
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
        )
        .unwrap();
        assert_eq!(app.input_text(), "chào".replace('à', ""));
        on_key(
            &s,
            &mut app,
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        )
        .unwrap();
        assert_eq!(app.focus, Focus::Messages);
    }

    #[test]
    fn a_paste_stays_one_message() {
        let mut app = App::new("Test");
        app.focus = Focus::Input;
        on_paste(&mut app, "dòng 1\r\ndòng 2\n");
        assert_eq!(app.input_text(), "dòng 1\ndòng 2\n");
        app.set_input("");
        app.prompt = Prompt::Filter;
        on_paste(&mut app, "ab\ncd");
        assert_eq!(app.input_text(), "ab cd");
    }
}
