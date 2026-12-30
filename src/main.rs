//! Chathub in Rune: one window for Zalo, Slack and Telegram (their desktop apps, running inside
//! Chathub's own Wayland compositor) and Messenger, WhatsApp and X (their web apps, in one shared
//! Chromium on the same compositor).
//!
//! Threads: Rune's UI thread owns `Hub` (the services, the window). The compositor thread
//! (`comp`) owns the clients and the processes and sends back `Scene`s. Browser events, tray
//! clicks, notification clicks and the hibernation timer reach the UI through `AppHandle::update`.

mod agents;
mod appearance;
mod apps;
mod busproxy;
mod clipboard;
mod clitools;
mod comp;
mod control;
mod dbus;
mod desktop;
mod filedrag;
mod i18n;
mod inbox;
mod ini;
mod keymap;
mod layout;
mod model;
mod shortcuts;
mod status;
mod supervisor;
#[cfg(test)]
mod testutil;
mod textinput;
mod theme;
mod ui;
mod web;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use comp::{Input, Pane, Scene};
use model::Model;
use rune::{
    App as RuneApp, AppHandle, AppSpec, KeyEvent, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec,
    Tx, Waker,
};
use shortcuts::Action;
use smithay::reexports::calloop::channel::{self, Channel, Sender};
use web::WebService;

/// What the compositor thread needs, taken once the window exists.
struct Start {
    rx: Channel<Input>,
    apps: Vec<apps::App>,
    socket: String,
    web: web::Config,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Overlay {
    None,
    Settings,
    Help,
    Inbox,
}

/// The service menu (right-click on a sidebar button), in window points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Menu {
    pub row: usize,
    pub x: f32,
    pub y: f32,
}

pub struct Hub {
    pub model: Model,
    pub scene: Scene,
    tx: Sender<Input>,
    start: Option<Start>,
    handle: AppHandle<Hub>,
    /// Content area: width, height (points), scale.
    pub size: (i32, i32, f32),
    pub panes: Vec<Pane>,
    sent_layout: Option<(i32, i32, i64, Vec<Pane>, String)>,
    sent_want: Option<(Vec<String>, Vec<WebService>)>,
    held: HashSet<u32>,
    button: Option<u32>,
    pub menu: Option<Menu>,
    pub overlay: Overlay,
    /// The web service in a clean sign-in (`web::Browser::sign_in`), if any.
    pub signing_in: Option<String>,
    /// The window has the keyboard.
    active: bool,
    pub accent: String,
    web_urls: HashMap<String, String>,
    tray: Option<Tray>,
    tray_key: String,
    compositor_running: bool,
    quit_sent: bool,
    /// Set once the compositor has stopped the apps and the browser.
    comp_done: Arc<(Mutex<bool>, Condvar)>,
    images: Option<rune::ImageCache>,
    /// Each service's icon for the sidebar: the installed app's, or the page's.
    pub icons: HashMap<String, rune::Image>,
    /// zalo-cli and slack-cli, their skills and MCP servers, for the settings.
    pub zalo: clitools::CliTools,
    pub slack: clitools::CliTools,
    /// AI agents' way into the web services (Settings → AI agents).
    pub agents: agents::Bridge,
    /// Why the agents' address could not open, for the settings.
    pub agents_error: String,
    /// The agents' example commands were just copied: the click's number, or 0.
    pub agents_copied: u64,
    /// The desktop's light or dark (`appearance::DARK`, `LIGHT`, ...), and its watcher until
    /// `setup` starts it.
    desktop_scheme: u32,
    desktop: Option<appearance::Desktop>,
    /// The session bus the apps use; None without a session bus.
    bus: Option<Arc<busproxy::Proxy>>,
    sent_appearance: Option<(bool, appearance::Choice)>,
    /// New messages from every service (`inbox`); its adapters start with the compositor.
    pub inbox: Option<inbox::Inbox>,
    /// The conversation open in the inbox.
    pub convo: Convo,
}

/// The conversation open in the inbox: its history as the adapter reads it back, and the reply
/// being written.
/// Drafts, sends and their errors belong to their conversation (by `inbox::convo_key`), so
/// switching between conversations loses nothing and shows nothing of another.
#[derive(Default)]
pub struct Convo {
    /// `inbox::convo_key` of the open conversation.
    pub key: Option<String>,
    pub history: History,
    /// The replies being written.
    pub drafts: HashMap<String, rune::TextEdit>,
    /// The conversations whose reply is going now.
    pub sending: HashSet<String>,
    /// Why a conversation's last reply did not go.
    pub errors: HashMap<String, String>,
    /// Counts the picks and reads: an answer for an earlier one is dropped.
    turn: u64,
    /// The read on its way: (conversation, turn).
    reading: Option<(String, u64)>,
}

/// The open conversation's history, with the conversation it is of.
#[derive(Default)]
pub enum History {
    /// The adapter cannot read back (a notification), or nothing is open.
    #[default]
    None,
    Loading(String),
    Loaded(String, Vec<inbox::Message>),
    Failed(String, String),
}

/// How many messages of a conversation the inbox reads back.
const HISTORY: usize = 50;

/// An adapter's read or send on a thread: a panic in it is a failure the user sees, not a
/// field left at "Sending…" or a history left at "Reading…".
fn guarded<T>(work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err("the adapter failed (a bug in Chathub)".into()))
}

/// The messages of a history that belong to the conversation `key`. A history with messages
/// and none of them its own (a CLI that changed how it names chats) is an error, not an empty
/// conversation.
fn of_chat(key: &str, history: Vec<inbox::Message>) -> Result<Vec<inbox::Message>, String> {
    let read = history.len();
    let own: Vec<_> = history
        .into_iter()
        .filter(|m| inbox::convo_key(m) == key)
        .collect();
    if read > 0 && own.is_empty() {
        return Err(format!("the {read} messages read back are of another chat"));
    }
    Ok(own)
}

impl Hub {
    fn send(&self, ev: Input) {
        let _ = self.tx.send(ev);
    }

    pub fn id(&self, row: usize) -> String {
        self.model.service(row).spec.id.to_string()
    }

    /// The services that should run now: enabled and awake.
    fn want(&self) -> (Vec<String>, Vec<WebService>) {
        let mut native = Vec::new();
        let mut web = Vec::new();
        for s in self.model.services() {
            if !s.enabled || s.sleeping {
                continue;
            }
            if s.spec.native {
                native.push(s.spec.id.to_string());
            } else {
                let url = self
                    .web_urls
                    .get(s.spec.id)
                    .cloned()
                    .unwrap_or_else(|| s.spec.url.to_string());
                web.push(WebService {
                    id: s.spec.id.into(),
                    url,
                    hosts: s.spec.hosts.iter().map(|h| h.to_string()).collect(),
                });
            }
        }
        (native, web)
    }

    /// Tells the compositor what changed (services to run, panes) and updates the tray. Called
    /// after anything that changes the model.
    pub fn sync(&mut self) {
        let want = self.want();
        if self.sent_want.as_ref() != Some(&want) {
            let web: Vec<&str> = want.1.iter().map(|w| w.id.as_str()).collect();
            eprintln!("[chathub] want native={:?} web={web:?}", want.0);
            self.send(Input::Want {
                native: want.0.clone(),
                web: want.1.clone(),
            });
            self.sent_want = Some(want);
        }
        let (w, h, scale) = self.size;
        self.panes = layout::panes(&self.model, w, h);
        let current = self.id(self.model.current());
        let key = (
            w,
            h,
            (scale * 1000.0) as i64,
            self.panes.clone(),
            current.clone(),
        );
        if w > 0 && h > 0 && self.sent_layout.as_ref() != Some(&key) {
            self.send(Input::Layout {
                w,
                h,
                scale: f64::from(scale),
                panes: self.panes.clone(),
                current,
            });
            self.sent_layout = Some(key);
        }
        self.update_tray();
    }

    pub fn open(&mut self, row: usize) {
        self.menu = None;
        self.model.set_current(row);
        self.sync();
    }

    pub fn open_beside(&mut self, row: usize) {
        self.menu = None;
        self.model.open_split(row);
        self.sync();
    }

    pub fn reload(&mut self, row: usize) {
        self.menu = None;
        self.send(Input::Restart(self.id(row)));
    }

    pub fn sleep_now(&mut self, row: usize) {
        self.menu = None;
        self.model.sleep(row);
        self.sync();
    }

    pub fn set_enabled(&mut self, row: usize, on: bool) {
        self.menu = None;
        self.model.set_enabled(row, on);
        self.sync();
    }

    pub fn set_zoom(&mut self, row: usize, zoom: f64) {
        self.model.set_zoom(row, zoom);
        if !self.model.service(row).spec.native {
            self.send(Input::Zoom(self.id(row), self.model.service(row).zoom));
        }
    }

    pub fn pane_action(&mut self, row: usize, act: status::Act) {
        let id = self.id(row);
        match act {
            status::Act::Enable => self.set_enabled(row, true),
            status::Act::Wake => {
                self.model.wake(row);
                self.sync();
            }
            status::Act::Start => self.send(Input::Start(id)),
            status::Act::Restart => self.send(Input::Restart(id)),
            status::Act::TakeOver => self.send(Input::TakeOver(id)),
            status::Act::FinishSignIn => self.finish_sign_in(),
        }
    }

    /// The service's page in a browser no program drives, for sign-in pages that refuse a driven
    /// one (`web::Browser::sign_in`).
    pub fn sign_in(&mut self, row: usize) {
        self.menu = None;
        self.send(Input::Web(web::Request::SignIn(self.id(row))));
    }

    pub fn finish_sign_in(&mut self) {
        self.menu = None;
        self.send(Input::Web(web::Request::FinishSignIn));
    }

    /// A press in the content area: the pane under it becomes current.
    fn press_at(&mut self, x: f32, y: f32) {
        let Some(id) = layout::pane_at(&self.panes, x, y).map(str::to_string) else {
            return;
        };
        if let Some(row) = self.model.index_of(&id) {
            if row != self.model.current() {
                self.model.set_current(row);
                self.sync();
            }
        }
    }

    pub fn toggle_dnd(&mut self) {
        let on = !self.model.do_not_disturb();
        self.model.set_do_not_disturb(on);
        self.sync();
    }

    /// Whether Chathub is dark now: the user's choice, or the desktop's.
    pub fn dark(&self) -> bool {
        appearance::is_dark(self.model.appearance().scheme(self.desktop_scheme))
    }

    /// Light or dark to the web pages and the apps, after the choice or the desktop changed.
    fn apply_appearance(&mut self) {
        let now = (self.dark(), self.model.appearance());
        if self.sent_appearance == Some(now) {
            return;
        }
        if self.sent_appearance.map(|(d, _)| d) != Some(now.0) {
            self.send(Input::Dark(now.0));
        }
        self.sent_appearance = Some(now);
        let look = if now.0 { "dark" } else { "light" };
        eprintln!("[chathub] appearance {look} ({})", now.1.key());
        if let Some(bus) = &self.bus {
            bus.set_forced(now.1.forced());
        }
    }

    pub fn set_appearance(&mut self, c: appearance::Choice) {
        self.model.set_appearance(c);
        self.apply_appearance();
    }

    /// The sidebar's button and Ctrl+Shift+L: the other one of light and dark, kept whatever the
    /// desktop does (Settings goes back to following it).
    pub fn toggle_light(&mut self) {
        let c = if self.dark() {
            appearance::Choice::Light
        } else {
            appearance::Choice::Dark
        };
        self.set_appearance(c);
    }

    fn desktop_changed(&mut self, scheme: u32) {
        self.desktop_scheme = scheme;
        self.apply_appearance();
    }

    pub fn toggle_settings(&mut self) {
        if self.overlay == Overlay::Settings {
            self.overlay = Overlay::None;
        } else {
            // zalo-cli or slack-cli may have been installed or removed since.
            self.zalo.refresh();
            self.slack.refresh();
            self.check_slack_account();
            self.overlay = Overlay::Settings;
        }
    }

    pub fn tools_mut(&mut self, kind: clitools::Kind) -> &mut clitools::CliTools {
        match kind {
            clitools::Kind::Zalo => &mut self.zalo,
            clitools::Kind::Slack => &mut self.slack,
        }
    }

    /// Puts the tool in ~/.local/bin and links its skills.
    pub fn install_tools(&mut self, kind: clitools::Kind) {
        self.tools_mut(kind).install();
        if kind == clitools::Kind::Slack {
            self.check_slack_account();
        }
    }

    /// Who slack-cli is signed in as, for its card, asked off the UI thread.
    fn check_slack_account(&mut self) {
        let Some(job) = self.slack.start_status() else {
            return;
        };
        let handle = self.handle.clone();
        let _ = std::thread::Builder::new()
            .name("slack-status".into())
            .spawn(move || {
                let account = job.run();
                handle.update(move |s: &mut Hub, _| s.slack.status_done(account));
            });
    }

    pub fn add_mcp(&mut self, kind: clitools::Kind) {
        let Some(job) = self.tools_mut(kind).start_mcp() else {
            return;
        };
        let handle = self.handle.clone();
        let _ = std::thread::Builder::new()
            .name(format!("{}-mcp", kind.id()))
            .spawn(move || {
                let errors = job.run();
                handle.update(move |s: &mut Hub, _| s.tools_mut(kind).mcp_done(errors));
            });
    }

    /// Puts the tool's example commands on the desktop's clipboard.
    pub fn copy_examples(&mut self, kind: clitools::Kind) {
        copy_to_clipboard(kind.examples());
        // "Copied" for 2 s after the latest click.
        let tools = self.tools_mut(kind);
        tools.copied += 1;
        let shown = tools.copied;
        let handle = self.handle.clone();
        let _ = std::thread::Builder::new()
            .name(format!("{}-examples", kind.id()))
            .spawn(move || {
                std::thread::sleep(Duration::from_secs(2));
                handle.update(move |s: &mut Hub, _| {
                    let tools = s.tools_mut(kind);
                    if tools.copied == shown {
                        tools.copied = 0;
                    }
                });
            });
    }

    /// Puts agent-browser's example commands for Chathub on the desktop's clipboard.
    pub fn copy_agent_examples(&mut self) {
        copy_to_clipboard(agents::EXAMPLES);
        // "Copied" for 2 s after the latest click.
        self.agents_copied += 1;
        let shown = self.agents_copied;
        let handle = self.handle.clone();
        let _ = std::thread::Builder::new()
            .name("agents-examples".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_secs(2));
                handle.update(move |s: &mut Hub, _| {
                    if s.agents_copied == shown {
                        s.agents_copied = 0;
                    }
                });
            });
    }

    /// Settings → AI agents: opens or closes their address.
    pub fn set_agent_access(&mut self, on: bool) {
        self.model.set_agent_access(on);
        self.agents_error.clear();
        match self.agents.set_enabled(on) {
            Ok(()) if on => eprintln!(
                "[chathub] AI agents: 127.0.0.1:{}",
                self.agents.port().unwrap_or(0)
            ),
            Ok(()) => eprintln!("[chathub] AI agents: off"),
            Err(e) => {
                eprintln!("[chathub] AI agents: {e}");
                self.agents_error = e;
            }
        }
    }

    pub fn quit(&mut self) {
        if let Some(ib) = &mut self.inbox {
            ib.stop();
        }
        if self.compositor_running {
            // The compositor stops the apps and the browser, then quits the app (`quit_done`).
            self.quit_sent = true;
            self.send(Input::Quit);
        } else {
            self.handle.quit();
        }
    }

    pub fn hide(&mut self) {
        self.release_all();
        self.handle.hide();
    }

    pub fn run_action(&mut self, a: Action) {
        let row = self.model.current();
        match a {
            Action::Open(n) => {
                if let Some(r) = self.model.enabled_at(n - 1) {
                    self.open(r);
                }
            }
            Action::Step(d) => {
                self.model.step(d);
                self.sync();
            }
            Action::ToggleSplit => {
                self.model.toggle_split();
                self.sync();
            }
            Action::Reload => self.reload(row),
            Action::ZoomIn | Action::ZoomOut | Action::ZoomReset => {
                let z = shortcuts::zoom_step(self.model.service(row).zoom, a);
                self.set_zoom(row, z);
            }
            Action::DoNotDisturb => self.toggle_dnd(),
            Action::LightMode => self.toggle_light(),
            Action::Settings => self.toggle_settings(),
            Action::Help => {
                self.overlay = if self.overlay == Overlay::Help {
                    Overlay::None
                } else {
                    Overlay::Help
                }
            }
            Action::Hide => self.hide(),
            Action::Quit => self.quit(),
        }
    }

    fn on_scene(&mut self, scene: Scene) {
        // A native app's unread count is in its window title ("Telegram (3)").
        for (id, title) in &scene.titles {
            if let Some(row) = self.model.index_of(id) {
                if self.model.service(row).spec.native {
                    self.model.report_title(row, title);
                }
            }
        }
        // State changes go to the log (the UI tests read them).
        for a in &scene.apps {
            if !self
                .scene
                .apps
                .iter()
                .any(|b| b.id == a.id && b.state == a.state)
            {
                eprintln!("[chathub] {} {}", a.id, a.state.as_str());
            }
        }
        for w in &scene.windows {
            if !self.scene.windows.contains(w) {
                eprintln!("[chathub] {w} window");
            }
        }
        self.scene = scene;
        self.update_tray();
    }

    fn on_web(&mut self, ev: web::Event) {
        match ev {
            web::Event::Badge { service, value } => {
                if let Some(row) = self.model.index_of(&service) {
                    self.model.report_badge(row, &value);
                    self.update_tray();
                }
            }
            web::Event::Notify {
                service,
                session,
                page,
                index,
                title,
                body,
            } => {
                let Some(row) = self.model.index_of(&service) else {
                    return;
                };
                // Every notification goes to the inbox, whatever reaches the desktop.
                let m = inbox::web_message(
                    &service,
                    (&session, &page, index),
                    &title,
                    &body,
                    model::now_ms(),
                );
                self.on_inbox(inbox::Event::Message(m));
                if !self.model.should_notify(row, self.active) {
                    return;
                }
                let svc = self.model.service(row);
                let handle = self.handle.clone();
                desktop::notify(&service, &title, &body, svc.sound, move || {
                    handle.update(move |s: &mut Hub, _| {
                        s.open(row);
                        s.send(Input::Web(web::Request::ClickNotification {
                            session,
                            page,
                            index,
                        }));
                        s.handle.show();
                        s.handle.focus();
                    });
                });
            }
            web::Event::Popup {
                url,
                external: true,
                ..
            } => desktop::open_url(&url),
            web::Event::Popup { .. } => {}
            web::Event::Download {
                service,
                file,
                state,
            } => {
                let title = match state.as_str() {
                    "completed" => i18n::tr("Download finished"),
                    "canceled" | "interrupted" => i18n::tr("Download failed"),
                    _ => return,
                };
                let name = std::path::Path::new(&file)
                    .file_name()
                    .map_or(file.clone(), |n| n.to_string_lossy().into_owned());
                desktop::notify(&service, &title, &name, false, || {});
            }
            web::Event::Icon { service, png } => {
                if let Some(images) = &self.images {
                    eprintln!("[chathub] {service} icon");
                    self.icons.insert(service, images.load(png));
                }
            }
            web::Event::Exited(why) => eprintln!("[web] browser exited: {why}"),
            web::Event::SignIn(id) => {
                match &id {
                    Some(id) => eprintln!("[chathub] {id} clean sign-in"),
                    None => eprintln!("[chathub] clean sign-in over"),
                }
                self.signing_in = id;
            }
            web::Event::Log(line) => {
                if std::env::var_os("CHATHUB_DEBUG").is_some() {
                    eprintln!("[web] {line}");
                }
            }
        }
    }

    /// A `--start|--stop|--state <app>` command from another process; the compositor answers.
    fn on_inbox(&mut self, ev: inbox::Event) {
        let Some(ib) = &mut self.inbox else { return };
        let key = match &ev {
            inbox::Event::Message(m) => Some(inbox::convo_key(m)),
            inbox::Event::Health { .. } => None,
        };
        if ib.accept(ev) && self.overlay == Overlay::Inbox {
            // Looking at it: nothing is new, and the open conversation is read.
            ib.unseen = 0;
            if key.is_some() && key == self.convo.key {
                ib.mark_read(key.as_deref().unwrap_or_default());
            }
        }
    }

    pub fn toggle_inbox(&mut self) {
        self.menu = None;
        self.overlay = if self.overlay == Overlay::Inbox {
            Overlay::None
        } else {
            if let Some(ib) = &mut self.inbox {
                ib.unseen = 0;
                if let Some(key) = &self.convo.key {
                    ib.mark_read(key);
                }
            }
            Overlay::Inbox
        };
        if self.overlay == Overlay::Inbox {
            self.load_history(false);
        }
    }

    /// A conversation picked in the inbox: read, and its history asked for.
    pub fn select_convo(&mut self, key: String) {
        let Some(ib) = &mut self.inbox else { return };
        ib.mark_read(&key);
        if self.convo.key.as_deref() != Some(key.as_str()) {
            self.convo.key = Some(key);
            self.convo.history = History::None;
        }
        self.load_history(false);
    }

    /// Back from a conversation to the list (a narrow window shows one of them).
    pub fn close_convo(&mut self) {
        self.convo.turn += 1;
        self.convo.key = None;
        self.convo.history = History::None;
    }

    /// The open conversation's chat id and its adapter's work on it, when the adapter `can`.
    fn convo_actions(
        &self,
        can: impl Fn(inbox::Caps) -> bool,
    ) -> Option<(String, Arc<dyn inbox::Actions>)> {
        let ib = self.inbox.as_ref()?;
        let key = self.convo.key.as_deref()?;
        let c = ib.conversations().into_iter().find(|c| c.key == key)?;
        let (caps, actions) = ib.actions(c.adapter)?;
        Some((c.chat.id.filter(|_| can(caps))?, actions))
    }

    /// Reads the open conversation's history, on a thread; what was there stays shown until
    /// the answer comes. Each call starts a new turn, so an answer for an earlier pick never
    /// lands on this one. Unless `again` (after a reply), a read of it already on its way does.
    fn load_history(&mut self, again: bool) {
        let target = self
            .convo
            .key
            .clone()
            .zip(self.convo_actions(|c| c.history));
        let Some((key, (chat, actions))) = target else {
            self.convo.turn += 1;
            self.convo.history = History::None;
            return;
        };
        if !again && self.convo.reading == Some((key.clone(), self.convo.turn)) {
            return;
        }
        self.convo.turn += 1;
        let turn = self.convo.turn;
        if !matches!(&self.convo.history, History::Loaded(k, _) if *k == key) {
            self.convo.history = History::Loading(key.clone());
        }
        self.convo.reading = Some((key.clone(), turn));
        let handle = self.handle.clone();
        let mine = key.clone();
        let started = std::thread::Builder::new()
            .name("inbox-history".into())
            .spawn(move || {
                let got =
                    guarded(|| actions.history(&chat, HISTORY)).and_then(|v| of_chat(&key, v));
                handle.update(move |s: &mut Hub, _| {
                    if s.convo.reading == Some((key.clone(), turn)) {
                        s.convo.reading = None;
                    }
                    if s.convo.turn != turn {
                        eprintln!("[inbox] history for an earlier pick dropped");
                        return;
                    }
                    s.convo.history = match got {
                        Ok(v) => History::Loaded(key, v),
                        Err(e) => History::Failed(key, e),
                    };
                });
            });
        if let Err(e) = started {
            self.convo.reading = None;
            self.convo.history = History::Failed(mine, e.to_string());
        }
    }

    /// Sends the reply written in the open conversation, on a thread. It stays in the field
    /// until the service took it, and stays there with the reason if it did not, whichever
    /// conversation is open by then.
    pub fn send_reply(&mut self) {
        let Some(key) = self.convo.key.clone() else {
            return;
        };
        let text = self
            .convo
            .drafts
            .get(&key)
            .map_or(String::new(), |d| d.text.trim().to_string());
        if self.convo.sending.contains(&key) || text.is_empty() {
            return;
        }
        let Some((chat, actions)) = self.convo_actions(|c| c.reply) else {
            return;
        };
        self.convo.sending.insert(key.clone());
        self.convo.errors.remove(&key);
        let handle = self.handle.clone();
        let mine = key.clone();
        let started = std::thread::Builder::new()
            .name("inbox-send".into())
            .spawn(move || {
                let sent = guarded(|| actions.send(&chat, &text));
                handle.update(move |s: &mut Hub, _| {
                    s.convo.sending.remove(&key);
                    match sent {
                        Err(e) => {
                            eprintln!("[inbox] reply not sent: {e}");
                            s.convo.errors.insert(key, e);
                        }
                        Ok(()) => {
                            // Typed on while it went: that stays.
                            if s.convo
                                .drafts
                                .get(&key)
                                .is_some_and(|d| d.text.trim() == text)
                            {
                                s.convo.drafts.remove(&key);
                            }
                            if s.convo.key.as_ref() == Some(&key) {
                                s.load_history(true);
                            }
                        }
                    }
                });
            });
        if let Err(e) = started {
            self.convo.sending.remove(&mine);
            self.convo.errors.insert(mine, e.to_string());
        }
    }

    /// A message picked in the inbox: its service, and for a page notification its chat.
    pub fn open_message(&mut self, m: &inbox::Message) {
        let Some(row) = self.model.index_of(&m.service) else {
            return;
        };
        self.overlay = Overlay::None;
        if !self.model.service(row).enabled {
            return;
        }
        if self.model.service(row).sleeping {
            self.model.wake(row);
        }
        self.open(row);
        if let inbox::Open::WebNotification {
            session,
            page,
            index,
        } = &m.open
        {
            self.send(Input::Web(web::Request::ClickNotification {
                session: session.clone(),
                page: page.clone(),
                index: *index,
            }));
        }
    }

    pub fn set_inbox(&mut self, row: usize, on: bool) {
        self.model.set_inbox(row, on);
        let id = self.id(row);
        if let Some(ib) = &mut self.inbox {
            ib.set_muted(&id, !on);
        }
    }

    fn command(&mut self, verb: String, app: String, reply: std::sync::mpsc::Sender<String>) {
        let Some(row) = self.model.index_of(&app) else {
            let _ = reply.send(format!("error unknown app {app}"));
            return;
        };
        if verb == "start" {
            let svc = self.model.service(row);
            // Turned off in the settings by the user: that stays so.
            if !svc.enabled {
                let _ = reply.send(format!(
                    "error {}",
                    i18n::trf("%1 is turned off in Chathub's settings.", &[svc.spec.name])
                ));
                return;
            }
            if svc.sleeping {
                self.model.wake(row);
                self.sync();
            }
        }
        self.send(Input::Command {
            verb,
            id: app,
            reply,
        });
    }

    fn check_hibernation(&mut self) {
        let slept = self.model.check_hibernation(model::now_ms());
        for row in &slept {
            eprintln!("[chathub] {} asleep", self.id(*row));
        }
        if !slept.is_empty() {
            self.sync();
        }
    }

    fn release_all(&mut self) {
        for code in self.held.drain() {
            let _ = self.tx.send(Input::Key {
                code,
                pressed: false,
            });
        }
    }

    fn tray_menu(&self) -> Vec<TrayItem> {
        vec![
            TrayItem::action("open", i18n::tr("Open")),
            TrayItem::check(
                "dnd",
                i18n::tr("Do not disturb"),
                self.model.do_not_disturb(),
            ),
            TrayItem::Separator,
            TrayItem::action("quit", i18n::tr("Quit")),
        ]
    }

    fn update_tray(&mut self) {
        let unread = self.model.total_unread();
        let key = format!("{unread}{}", self.model.do_not_disturb());
        if key == self.tray_key {
            return;
        }
        self.tray_key = key;
        if let Some(t) = &self.tray {
            t.set_menu(self.tray_menu());
            let _ = t.set_icon(tray_icon(&self.accent, unread > 0));
            t.set_tooltip(if unread > 0 {
                format!("Chathub ({unread})")
            } else {
                "Chathub".into()
            });
        }
    }
}

/// Puts `text` on the desktop's clipboard (`CHATHUB_WL_COPY` in tests).
fn copy_to_clipboard(text: &str) {
    let copy = std::env::var("CHATHUB_WL_COPY")
        .ok()
        .filter(|c| !c.trim().is_empty())
        .unwrap_or_else(|| "wl-copy".into());
    let argv = apps::split_command(&copy);
    let mut cmd = std::process::Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .args(["--type", "text/plain;charset=utf-8"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[chathub] {}: {e}", argv[0]);
            return;
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = std::io::Write::write_all(&mut stdin, text.as_bytes());
    }
    // wl-copy forks to serve the copy; this is its parent, gone at once.
    clipboard::reap_within(child, Duration::from_secs(5));
}

/// The tray icon: a round accent-coloured mark, with a red dot while anything is unread.
fn tray_icon(accent: &str, unread: bool) -> TrayIcon {
    const N: u32 = 22;
    let [r, g, b, _] = theme::rgba(accent);
    let mut px = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let d = ((fx - 11.0).powi(2) + (fy - 11.0).powi(2)).sqrt();
            let dot = ((fx - 17.0).powi(2) + (fy - 5.0).powi(2)).sqrt();
            let (cr, cg, cb, a) = if unread && dot <= 4.5 {
                (
                    0xf7 as f32 / 255.0,
                    0x76 as f32 / 255.0,
                    0x8e as f32 / 255.0,
                    1.0,
                )
            } else if d <= 9.0 {
                // A ring: the middle is see-through, so it reads as a speech mark on any bar.
                (r, g, b, if d >= 5.0 { 1.0 } else { 0.0 })
            } else {
                (0.0, 0.0, 0.0, 0.0)
            };
            px.extend([
                (cr * 255.0) as u8,
                (cg * 255.0) as u8,
                (cb * 255.0) as u8,
                (a * 255.0) as u8,
            ]);
        }
    }
    TrayIcon::rgba(N, N, px)
}

// ---- input ------------------------------------------------------------------------------------

/// The icon inside a sidebar tile, in points (as the Qt app's 26 px favicon).
pub const ICON_PT: f32 = 26.0;
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;
const BTN_SIDE: u32 = 0x113;
const BTN_EXTRA: u32 = 0x114;

fn button_code(b: rune::PointerButton) -> u32 {
    match b {
        rune::PointerButton::Secondary => BTN_RIGHT,
        rune::PointerButton::Middle => BTN_MIDDLE,
        rune::PointerButton::Back => BTN_SIDE,
        rune::PointerButton::Forward => BTN_EXTRA,
        _ => BTN_LEFT,
    }
}

/// Makes the client's held modifiers match `mods` before a key: a key Rune reports with Ctrl
/// held must reach the client with Ctrl down even if no `Key::Modifier` press came first.
fn sync_mods(s: &mut Hub, mods: rune::Mods) {
    // Off macOS, `cmd` is Rune's name for Ctrl as the shortcut key; some paths set only it.
    let ctrl = mods.ctrl || mods.cmd;
    for (on, left, right) in [
        (mods.shift, 42, 54),
        (ctrl, 29, 97),
        (mods.alt, 56, 100),
        (mods.logo, 125, 126),
    ] {
        let down = s.held.contains(&left) || s.held.contains(&right);
        if on && !down {
            s.held.insert(left);
            s.send(Input::Key {
                code: left,
                pressed: true,
            });
        } else if !on && down {
            for code in [left, right] {
                if s.held.remove(&code) {
                    s.send(Input::Key {
                        code,
                        pressed: false,
                    });
                }
            }
        }
    }
}

/// Every key comes here first: Chathub's shortcuts, the overlays, then the current client.
fn key_down(s: &mut Hub, ev: &KeyEvent, _: &mut Tx) -> bool {
    if s.overlay != Overlay::None || s.menu.is_some() {
        if ev.key == rune::Key::Escape {
            s.overlay = Overlay::None;
            s.menu = None;
            return true;
        }
        if let Some(a) = shortcuts::action(ev) {
            s.run_action(a);
            return true;
        }
        // Rune's own widgets (the settings) take the rest; nothing reaches the client.
        return false;
    }
    if let Some(a) = shortcuts::action(ev) {
        // A native app's window has the keyboard; with none on screen every shortcut is Chathub's.
        let id = s.id(s.model.current());
        let native_window =
            s.model.service(s.model.current()).spec.native && s.scene.windows.contains(&id);
        if a.always() || !native_window {
            s.run_action(a);
            return true;
        }
    }
    let Some((code, modifier)) = keymap::evdev(&ev.key) else {
        return false;
    };
    match modifier {
        Some(pressed) => {
            if pressed {
                s.held.insert(code);
            } else {
                s.held.remove(&code);
            }
            s.send(Input::Key { code, pressed });
        }
        None => {
            // Typed text says itself whether Shift made it ("H", "!"), whatever `mods` reports;
            // with Ctrl or Alt held it is a shortcut, whose Shift counts (Ctrl+Shift+V pastes in a
            // terminal).
            let mut mods = ev.mods;
            if let rune::Key::Text(t) = &ev.key {
                let needs = t.chars().next().is_some_and(keymap::needs_shift);
                let shortcut = mods.ctrl || mods.cmd || mods.alt;
                mods.shift = needs || (shortcut && mods.shift);
            }
            sync_mods(s, mods);
            // A held key repeats as more presses; the client sees each as a fresh press.
            if s.held.contains(&code) {
                s.send(Input::Key {
                    code,
                    pressed: false,
                });
            }
            s.held.insert(code);
            s.send(Input::Key {
                code,
                pressed: true,
            });
        }
    }
    true
}

/// Whether the app's text field takes the input method now: nothing of Chathub's own on top.
pub fn ime_wanted(s: &Hub) -> bool {
    s.overlay == Overlay::None && s.menu.is_none() && s.scene.ime.is_some()
}

/// The desktop's input method composed something for the app's text field.
fn on_ime(s: &mut Hub, ime: &rune::Ime, _: &mut Tx) -> bool {
    let text = match ime {
        rune::Ime::Preedit(text, cursor, _) => comp::ImeText::Preedit(text.clone(), *cursor),
        rune::Ime::Commit(text) => comp::ImeText::Commit(text.clone()),
        _ => return false,
    };
    // A composition still open when the field went away ends here: an empty preedit is still
    // sent (it clears what the app shows), a commit is dropped with nowhere to go.
    if !ime_wanted(s) && !matches!(&text, comp::ImeText::Preedit(t, _) if t.is_empty()) {
        return false;
    }
    s.send(Input::Ime(text));
    true
}

pub fn key_up(s: &mut Hub, ev: &KeyEvent, _: &mut Tx) -> bool {
    if let Some((code, None)) = keymap::evdev(&ev.key) {
        if s.held.remove(&code) {
            s.send(Input::Key {
                code,
                pressed: false,
            });
        }
        // Drop a Shift that only the typed character asked for.
        sync_mods(s, ev.mods);
    }
    true
}

fn focus(s: &mut Hub, on: bool, _: &mut Tx) {
    s.active = on;
    if !on {
        s.release_all();
    }
    s.send(Input::Focus(on));
}

pub fn content_layout(s: &mut Hub, w: f32, h: f32, scale: f32) {
    let size = (w.round() as i32, h.round() as i32, scale);
    if size != s.size && size.0 > 0 && size.1 > 0 {
        s.size = size;
        s.sync();
    }
}

pub fn content_drag(s: &mut Hub, d: &rune::Drag, button: rune::PointerButton) {
    s.send(Input::Motion {
        x: f64::from(d.x),
        y: f64::from(d.y),
    });
    match d.phase {
        rune::Phase::Down => {
            s.menu = None;
            s.press_at(d.x, d.y);
            let code = button_code(button);
            s.button = Some(code);
            s.send(Input::Button {
                code,
                pressed: true,
            });
        }
        rune::Phase::Up => {
            if let Some(code) = s.button.take() {
                s.send(Input::Button {
                    code,
                    pressed: false,
                });
            }
        }
        rune::Phase::Move => {}
    }
}

pub fn content_motion(s: &mut Hub, x: f32, y: f32) {
    s.send(Input::Motion {
        x: f64::from(x),
        y: f64::from(y),
    });
}

pub fn content_leave(s: &mut Hub) {
    s.send(Input::Leave);
}

/// A drag of files from the desktop came over the content area, or went (`paths` is None).
pub fn content_files_hover(s: &mut Hub, paths: Option<&[PathBuf]>, at: Option<(f32, f32)>) {
    s.send(Input::Files(match (paths, at) {
        (Some(paths), Some((x, y))) => filedrag::Event::Enter {
            paths: paths.to_vec(),
            x: f64::from(x),
            y: f64::from(y),
        },
        _ => filedrag::Event::Leave,
    }));
}

pub fn content_files_move(s: &mut Hub, x: f32, y: f32) {
    s.send(Input::Files(filedrag::Event::Move {
        x: f64::from(x),
        y: f64::from(y),
    }));
}

pub fn content_files_drop(s: &mut Hub, paths: &[PathBuf], x: f32, y: f32) {
    // As a click does: a caption typed next goes to the app that got the files.
    s.press_at(x, y);
    s.send(Input::Files(filedrag::Event::Drop {
        paths: paths.to_vec(),
        x: f64::from(x),
        y: f64::from(y),
    }));
}

pub fn content_wheel(s: &mut Hub, w: &rune::WheelEvent) {
    // Rune: positive moves content down. Wayland: positive scrolls down (content up).
    let v120 = w.ticks.map(|t| (0, (-t * 120.0) as i32));
    s.send(Input::Axis {
        dx: f64::from(-w.dx),
        dy: f64::from(-w.dy),
        v120,
        finger: w.precise,
        stop: w.phase == rune::GesturePhase::Ended,
    });
}

// ---- start ------------------------------------------------------------------------------------

fn setup(s: &mut Hub, waker: Waker) {
    let Some(start) = s.start.take() else { return };
    let handle = s.handle.clone();
    let images = rune::ImageCache::new(waker.clone());
    for app in start.apps.iter().filter(|a| !a.icon.is_empty()) {
        s.icons
            .insert(app.id.clone(), images.file(&app.icon, ICON_PT, 2.0));
    }
    s.images = Some(images);
    let publish = Box::new({
        let handle = handle.clone();
        move |scene: Scene| handle.update(move |s: &mut Hub, _| s.on_scene(scene))
    });
    let web_event: web::Emit = std::sync::Arc::new({
        let handle = handle.clone();
        move |ev| handle.update(move |s: &mut Hub, _| s.on_web(ev))
    });
    let served = control::serve(&start.socket, {
        let handle = handle.clone();
        let agents = s.agents.clone();
        move |line| {
            if line == control::CDP_URL {
                return match agents.url() {
                    Some(url) => format!("ok {url}"),
                    None => format!(
                        "error {}",
                        i18n::tr(
                            "AI agents are not allowed in: turn them on in Chathub's settings."
                        )
                    ),
                };
            }
            let (verb, app) = match control::parse(&line) {
                Ok((v, a)) => (v.to_string(), a.to_string()),
                Err(e) => return e,
            };
            let (reply, answer) = std::sync::mpsc::channel();
            handle.update(move |s: &mut Hub, _| s.command(verb, app, reply));
            answer
                .recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|_| "error no answer".into())
        }
    });
    let bound = served
        .map_err(|e| eprintln!("[chathub] no control socket: {e}"))
        .ok();
    // The inbox writes its feed only when this Chathub owns the control socket: a second one
    // must not write into the first one's.
    let files = bound.as_ref().map(|_| {
        (
            inbox::feed_path(&start.socket),
            inbox::status_path(&start.socket),
        )
    });
    // CHATHUB_INBOX=web: only the pages' notifications (tests that must not watch the session
    // bus or the user's Zalo, Slack and Telegram). CHATHUB_ZALO_CLI, CHATHUB_SLACK_CLI_BIN,
    // CHATHUB_TELEGRAM_CLI_BIN: zalo-cli's, slack-cli's and telegram-cli's paths (stand-ins in
    // tests).
    let mut adapters: Vec<Box<dyn inbox::Adapter>> = vec![Box::new(inbox::WebNotify)];
    if std::env::var("CHATHUB_INBOX").map_or(true, |v| v != "web") {
        adapters.push(Box::new(inbox::dbus::DesktopNotify::new(s.bus.clone())));
        let zalo_cli = std::env::var_os("CHATHUB_ZALO_CLI").map(PathBuf::from);
        adapters.push(Box::new(inbox::zalo::ZaloCli::new(zalo_cli)));
        let slack_cli = std::env::var_os("CHATHUB_SLACK_CLI_BIN").map(PathBuf::from);
        adapters.push(Box::new(inbox::slack::SlackCli::new(slack_cli)));
        let telegram_cli = std::env::var_os("CHATHUB_TELEGRAM_CLI_BIN").map(PathBuf::from);
        adapters.push(Box::new(inbox::telegram::TelegramCli::new(telegram_cli)));
    }
    let mut ib = inbox::Inbox::new(adapters, files);
    for svc in s.model.services() {
        ib.set_muted(svc.spec.id, !svc.inbox);
    }
    ib.start(Arc::new({
        let handle = handle.clone();
        move |ev| handle.update(move |s: &mut Hub, _| s.on_inbox(ev))
    }));
    s.inbox = Some(ib);
    let quit_done = Box::new({
        let handle = handle.clone();
        let done = s.comp_done.clone();
        move || {
            if let Some(b) = bound {
                b.remove();
            }
            let (lock, cv) = &*done;
            *lock.lock().unwrap() = true;
            cv.notify_all();
            handle.quit()
        }
    });
    let wiring = comp::Wiring {
        input: start.rx,
        waker,
        publish,
        web_event,
        quit_done,
        apps: start.apps,
        socket: start.socket,
        web: start.web,
    };
    std::thread::Builder::new()
        .name("compositor".into())
        .spawn(move || comp::run(wiring))
        .expect("compositor thread");
    s.compositor_running = true;
    if s.model.agent_access() {
        s.set_agent_access(true);
    }
    s.apply_appearance();
    if let Some(desktop) = s.desktop.take() {
        let (handle, bus) = (handle.clone(), s.bus.clone());
        let _ = std::thread::Builder::new()
            .name("appearance".into())
            .spawn(move || {
                desktop.watch(|scheme, portal| {
                    if let Some(bus) = &bus {
                        bus.set_desktop(scheme, portal);
                    }
                    handle.update(move |s: &mut Hub, _| s.desktop_changed(scheme));
                })
            });
    }
    // Saved zoom levels reach the pages as they load.
    for row in 0..s.model.len() {
        let svc = s.model.service(row);
        if !svc.spec.native && (svc.zoom - 1.0).abs() > 1e-6 {
            s.send(Input::Zoom(svc.spec.id.into(), svc.zoom));
        }
    }
    s.sync();
    start_tray(s);
    start_timers(handle);
}

fn start_tray(s: &mut Hub) {
    // Test runs never put anything on the desktop.
    if std::env::var("CHATHUB_DESKTOP").is_ok_and(|v| v == "log") {
        return;
    }
    let handle = s.handle.clone();
    let spec = TraySpec::new("chathub-rune", "Chathub", tray_icon(&s.accent, false))
        .tooltip("Chathub")
        .menu(s.tray_menu());
    let tray = Tray::new(spec, move |ev| {
        let handle2 = handle.clone();
        match ev {
            TrayEvent::Activate { .. } => {
                handle.show();
                handle.focus();
            }
            TrayEvent::Menu(id) => handle.update(move |s: &mut Hub, _| match id.as_str() {
                "open" => {
                    handle2.show();
                    handle2.focus();
                }
                "dnd" => s.toggle_dnd(),
                "quit" => s.quit(),
                _ => {}
            }),
            _ => {}
        }
    });
    match tray {
        Ok(t) => s.tray = Some(t),
        Err(e) => eprintln!("[chathub] no tray: {e:?}"),
    }
}

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

/// The hibernation check, and SIGTERM/SIGINT turned into a clean quit (the apps and the browser
/// are stopped, not orphaned).
fn start_timers(handle: AppHandle<Hub>) {
    unsafe {
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
    }
    let every = Duration::from_millis(
        env_u64("CHATHUB_HIBERNATE_CHECK_MS")
            .unwrap_or(30_000)
            .max(100),
    );
    let _ = std::thread::Builder::new()
        .name("timers".into())
        .spawn(move || {
            let mut waited = Duration::ZERO;
            let step = Duration::from_millis(100);
            loop {
                std::thread::sleep(step);
                if STOP.swap(false, Ordering::SeqCst) {
                    handle.update(|s: &mut Hub, _| s.quit());
                }
                waited += step;
                if waited >= every {
                    waited = Duration::ZERO;
                    handle.update(|s: &mut Hub, _| s.check_hibernation());
                }
            }
        });
}

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()))
}

fn env_path(name: &str, default: impl FnOnce() -> PathBuf) -> PathBuf {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(default)
}

/// The app quits some other way than Ctrl+Q or the tray (the session ends): the apps and the
/// browser are stopped before it goes.
fn on_quit(s: &mut Hub, _: &mut Tx) {
    if let Some(ib) = &mut s.inbox {
        ib.stop();
    }
    if !s.compositor_running {
        return;
    }
    if !s.quit_sent {
        s.quit_sent = true;
        s.send(Input::Quit);
    }
    // The browser gets up to 3 s, the apps 4 s, then 2 s more before SIGKILL (Supervisor's
    // Drop): wait a little longer than all of them.
    let (lock, cv) = &*s.comp_done;
    let done = lock.lock().unwrap();
    let _ = cv.wait_timeout_while(done, Duration::from_secs(10), |d| !*d);
}

fn reopen(_: &mut Hub, _: bool, _: &mut Tx) -> bool {
    // Rune's default shows and raises the hidden window.
    false
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args
        .first()
        .is_some_and(|a| matches!(a.as_str(), "--start" | "--stop" | "--state" | "--cdp-url"))
    {
        let socket = apps::socket_name(&apps::system_env());
        std::process::exit(control::send(&socket, &args));
    }
    if args.first().is_some_and(|a| a == "--inbox") {
        let socket = apps::socket_name(&apps::system_env());
        std::process::exit(inbox::cli::run(&socket, &args[1..]));
    }
    // A second launch hands over to the running Chathub (which shows its window) and exits.
    let instance =
        std::env::var("CHATHUB_INSTANCE_ID").unwrap_or_else(|_| "dev.chathub.Rune".into());
    if !rune::single_instance(&instance) {
        return;
    }
    i18n::init();
    let settings = env_path("CHATHUB_SETTINGS", || {
        home().join(".config/chathub-rune/settings.ini")
    });
    if let Some(dir) = settings.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut model = Model::new(Some(&settings));
    if let Some(ms) = env_u64("CHATHUB_HIBERNATE_MS") {
        model.set_hibernate_after_ms(ms as i64);
    }
    let env = apps::system_env();
    let socket = apps::socket_name(&env);
    let program = std::env::var("CHATHUB_CHROMIUM").unwrap_or_else(|_| web::default_program());
    let web_dir = env_path("CHATHUB_WEB_PROFILE", || match web::snap_name(&program) {
        // A snap cannot write under ~/.local; its own folder in ~/snap it can.
        Some(snap) => home().join(format!("snap/{snap}/common/chathub-rune-web")),
        None => home().join(".local/share/chathub-rune/web"),
    });
    let _ = std::fs::create_dir_all(&web_dir);
    let downloads = env_path("CHATHUB_DOWNLOADS", || home().join("Downloads"));
    // The desktop's light or dark, asked before the first frame; the apps' session bus, through
    // which they get Chathub's choice instead when it differs (busproxy.rs).
    let session = dbus::session_address();
    let desktop = session.as_deref().and_then(|a| {
        appearance::Desktop::open(a, Duration::from_millis(500))
            .map_err(|e| eprintln!("[chathub] no desktop color scheme: {e}"))
            .ok()
    });
    let desktop_scheme = desktop.as_ref().map_or(appearance::DARK, |d| d.scheme);
    let bus = session.and_then(|upstream| {
        let path = control::path(&socket).with_extension("bus");
        busproxy::Proxy::start(&path, upstream)
            .map_err(|e| eprintln!("[chathub] no session bus for the apps: {e}"))
            .ok()
            .map(Arc::new)
    });
    if let Some(bus) = &bus {
        if let Some(d) = &desktop {
            bus.set_desktop(d.scheme, d.portal.clone());
        }
        bus.set_forced(model.appearance().forced());
    }
    // A snap may connect only to the real bus.
    let web_bus = bus
        .as_ref()
        .filter(|_| web::snap_name(&program).is_none())
        .map(|b| b.address());
    let agents = agents::Bridge::default();
    let web = web::Config {
        bus: web_bus,
        agents: agents.clone(),
        program,
        user_data_dir: web_dir.to_string_lossy().into_owned(),
        downloads: downloads.to_string_lossy().into_owned(),
        socket: socket.clone(),
        flags: std::env::var("CHATHUB_WEB_FLAGS")
            .map(|f| f.split_whitespace().map(str::to_string).collect())
            .unwrap_or_default(),
    };
    // A service's web address, for tests: CHATHUB_WEB_MESSENGER=file:///.../index.html.
    let web_urls = model::catalog()
        .iter()
        .filter(|s| !s.native)
        .filter_map(|s| {
            std::env::var(format!("CHATHUB_WEB_{}", s.id.to_uppercase()))
                .ok()
                .map(|u| (s.id.to_string(), u))
        })
        .collect();
    let accent = theme::read_accent(&home().join(".config/omarchy"));

    // The window's Wayland app_id: matches chathub.desktop (StartupWMClass), so the desktop shows
    // its icon and window rules can name it.
    rune::set_app_id("chathub");
    let (tx, rx) = channel::channel::<Input>();
    let spec = AppSpec {
        setup: Some(setup),
        ..AppSpec::new("Chathub", (1200.0, 800.0), || unreachable!(), ui::view)
    };
    let mut app = RuneApp::new(spec)
        .modifier_keys()
        .on_key_capture(key_down)
        .on_ime(on_ime)
        .on_focus(focus)
        .keep_running()
        .on_reopen(reopen)
        .on_quit(on_quit);
    // Started with the session: the chats run, the window waits for the tray or a relaunch.
    if args.iter().any(|a| a == "--hidden") {
        app = app.windowless();
    }
    let handle = app.handle();
    let zalo = clitools::CliTools::new(clitools::Kind::Zalo, env.clone());
    let slack = clitools::CliTools::new(clitools::Kind::Slack, env.clone());
    let mut apps = apps::apps(&env);
    if let Some(bus) = &bus {
        for app in apps.iter_mut().filter(|a| !a.snap) {
            app.env
                .push(("DBUS_SESSION_BUS_ADDRESS".into(), bus.address()));
        }
    }
    let start = Start {
        rx,
        apps,
        socket,
        web,
    };
    app.init(move || Hub {
        model,
        scene: Scene::default(),
        tx,
        start: Some(start),
        handle,
        size: (0, 0, 1.0),
        panes: Vec::new(),
        sent_layout: None,
        sent_want: None,
        held: HashSet::new(),
        button: None,
        menu: None,
        overlay: Overlay::None,
        signing_in: None,
        active: false,
        accent,
        web_urls,
        tray: None,
        tray_key: String::new(),
        compositor_running: false,
        quit_sent: false,
        comp_done: Arc::new((Mutex::new(false), Condvar::new())),
        images: None,
        icons: HashMap::new(),
        zalo,
        slack,
        agents,
        agents_error: String::new(),
        agents_copied: 0,
        desktop_scheme,
        desktop,
        bus,
        sent_appearance: None,
        inbox: None,
        convo: Convo::default(),
    })
    .run();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(chat: &str, key: &str) -> inbox::Message {
        inbox::Message {
            service: "zalo".into(),
            adapter: "zalo-cli",
            key: key.into(),
            at_ms: 0,
            chat: inbox::Chat {
                id: Some(chat.into()),
                name: chat.into(),
            },
            sender: None,
            text: key.into(),
            outgoing: false,
            open: inbox::Open::Service,
        }
    }

    #[test]
    fn a_history_keeps_its_own_chat_and_says_when_it_has_none() {
        let key = inbox::convo_key(&said("g1", "x"));
        let got = of_chat(
            &key,
            vec![said("g1", "1"), said("g2", "2"), said("g1", "3")],
        );
        let keys: Vec<_> = got.unwrap().into_iter().map(|m| m.key).collect();
        assert_eq!(keys, ["1", "3"]);
        assert_eq!(of_chat(&key, vec![]), Ok(vec![]));
        let err = of_chat(&key, vec![said("g2", "1"), said("g3", "2")]).unwrap_err();
        assert!(
            err.contains("2 messages") && err.contains("another chat"),
            "{err}"
        );
    }

    #[test]
    fn a_panicking_adapter_is_a_failure() {
        assert_eq!(guarded(|| Ok::<_, String>(1)), Ok(1));
        assert_eq!(
            guarded(|| Err::<(), _>("no".to_string())),
            Err("no".to_string())
        );
        // Prints the panic, as Chathub's log would.
        let got = guarded(|| -> Result<(), String> { panic!("bug") });
        assert!(got.unwrap_err().contains("failed"));
    }
}
