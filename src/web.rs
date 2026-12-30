//! The web services (Messenger, WhatsApp, X) in one shared Chromium, each in its own profile
//! (`--profile-directory=<service id>`), each window an ordinary Wayland client of Chathub's
//! compositor. Sharing the browser, GPU and network processes keeps memory down: a second service
//! costs a renderer, not a second browser.
//!
//! The browser is driven over the DevTools protocol on `--remote-debugging-pipe` (fd 3 in, fd 4
//! out, messages split by NUL), so no port is open and no other local process can drive it. Every
//! page is attached paused before its first script, gets Chathub's page scripts (`badge.js`, a
//! Notification shim) and is resumed: the moment QtWebEngine's `DocumentCreation` injection ran.
//! Console messages carry badge counts and notifications back; popups, links that leave the
//! service, and downloads come from Target and Browser events. Chathub's light or dark reaches
//! every page as an emulated `prefers-color-scheme`, set before its first script and on a change.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, PipeReader, PipeWriter, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::agents::Bridge;
use crate::model::host_of;

/// The page scripts, in order: the shim first, so badge.js and the page see it.
const SHIM: &str = include_str!("../inject/notify-shim.js");
const BADGE: &str = include_str!("../inject/badge.js");
const DROP: &str = include_str!("../inject/drop.js");

/// Sign-in pages that stay inside a service (as in the model).
const AUTH_HOSTS: [&str; 3] = [
    "accounts.google.com",
    "appleid.apple.com",
    "login.microsoftonline.com",
];

/// Chromium switches that cut memory without changing what the pages do: no spare renderer kept
/// warm, no back/forward cache, no background networking or component updates, no extensions or
/// sync, no translate. Measured: about 20% less than plain flags (Messenger 489 → 370 MiB with
/// `--disable-gpu`, see README). Every feature sits in one `--disable-features`: a second switch
/// would replace the first. Not `--enable-low-end-device-mode`: it rasterizes tiles in RGBA4444,
/// so pages come out banded and off colour (#f4f6fb drawn as #eeeeff, one 512 px tile at a time).
pub const LEAN_FLAGS: &[&str] = &[
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-features=SpareRendererForSitePerProcess,BackForwardCache,OptimizationHints,\
OptimizationGuideModelDownloading,OptimizationHintsFetching,OptimizationTargetPrediction,MediaRouter,\
DialMediaRouteProvider,Translate,AutofillServerCommunication,CertificateTransparencyComponentUpdater,\
InterestFeedContentSuggestions,PrivacySandboxSettings4,LensOverlay,HistoryEmbeddings",
    "--disable-extensions",
    "--disable-component-extensions-with-background-pages",
    "--disable-component-update",
    "--disable-sync",
    "--disable-background-networking",
    "--disable-default-apps",
    "--no-pings",
    "--disable-breakpad",
    "--disable-domain-reliability",
    "--password-store=basic",
];

/// The browser binary itself: `/usr/bin/chromium` is a wrapper that also reads the user's
/// `chromium-flags.conf` (their extensions would load into every service).
/// Ubuntu's Chromium is the snap, `/snap/bin/chromium`; a `.deb` Chromium on Ubuntu (the xtradeb
/// PPA) lands where Debian's does. Without any Chromium, Google Chrome's `.deb` serves.
pub fn default_program() -> String {
    for p in [
        "/usr/lib/chromium/chromium",
        "/usr/lib/chromium-browser/chromium-browser",
        "/snap/bin/chromium",
        "/opt/google/chrome/google-chrome",
    ] {
        if std::path::Path::new(p).exists() {
            return p.into();
        }
    }
    "chromium".into()
}

/// The snap's name when `program` (a path, or a name looked up on `PATH`) is a snap, such as
/// Ubuntu's Chromium. A snap is confined: it may connect only to Wayland sockets named
/// `wayland-<digit>…`, and in the home folder it may not touch names that start with a dot.
pub fn snap_name(program: &str) -> Option<String> {
    let path = if program.contains('/') {
        std::path::PathBuf::from(program)
    } else {
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|d| d.join(program))
            .find(|p| p.exists())?
    };
    let name = path.strip_prefix("/snap/bin").ok()?.to_str()?;
    // `chromium.chromedriver` is an app of the `chromium` snap.
    Some(name.split('.').next()?.to_string()).filter(|n| !n.is_empty())
}

#[derive(Clone, Debug, PartialEq)]
pub struct WebService {
    pub id: String,
    pub url: String,
    pub hosts: Vec<String>,
}

impl WebService {
    /// Whether a page at `url` stays inside this service: its own site, a sign-in page, or a
    /// blank/blob/data page. Anything else opens in the system browser.
    pub fn keeps_inside(&self, url: &str) -> bool {
        let scheme = url
            .split_once(':')
            .map(|(s, _)| s.to_ascii_lowercase())
            .unwrap_or_default();
        if matches!(scheme.as_str(), "about" | "blob" | "data") {
            return true;
        }
        let own_scheme = self
            .url
            .split_once(':')
            .map(|(s, _)| s.to_ascii_lowercase())
            .unwrap_or_default();
        let host = host_of(url);
        if scheme == "file" {
            // A local test page stands in for a service: its own folder stays inside.
            return own_scheme == "file";
        }
        if host.is_empty() || !matches!(scheme.as_str(), "https" | "http") {
            return false;
        }
        let own = host_of(&self.url);
        std::iter::once(own.as_str())
            .chain(self.hosts.iter().map(String::as_str))
            .chain(AUTH_HOSTS)
            .filter(|h| !h.is_empty())
            .any(|h| host == h || host.ends_with(&format!(".{h}")))
    }

    fn owns_first_page(&self, url: &str) -> bool {
        url.starts_with(&self.url)
            || (!host_of(url).is_empty()
                && self.keeps_inside(url)
                && host_of(url) != "accounts.google.com")
    }
}

/// Where a link really goes. Messenger and Facebook send a chat's links through their link shim
/// (`https://l.messenger.com/l.php?u=<link>&h=…`, also l.facebook.com and lm.facebook.com), a
/// page of their own that then leaves for the link: judged by its own host it would stay inside.
/// A shim link it cannot vouch for goes on to Facebook's "Leaving Facebook" page
/// (`https://www.facebook.com/flx/warn/?u=<link>`): the link is what opens there too.
fn destination(url: &str) -> String {
    unshim(url).unwrap_or_else(|| url.to_string())
}

fn unshim(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let (path, query) = rest[rest.find('/')?..].split_once('?')?;
    let shim = match host_of(url).as_str() {
        "l.messenger.com" | "l.facebook.com" | "lm.facebook.com" => path == "/l.php",
        "www.facebook.com" | "facebook.com" | "m.facebook.com" => {
            matches!(path, "/flx/warn/" | "/flx/warn")
        }
        _ => false,
    };
    if !shim {
        return None;
    }
    let query = query.split('#').next().unwrap_or_default();
    let link = query.split('&').find_map(|kv| kv.strip_prefix("u="))?;
    percent_decode(link).filter(|l| !l.is_empty())
}

/// A query value, decoded: `%XX` escapes and `+` for a space. None if it is not UTF-8.
fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = b
            .get(i + 1..i + 3)
            .filter(|h| h.iter().all(u8::is_ascii_hexdigit))
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (b[i], hex) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 3;
            }
            (b'+', _) => {
                out.push(b' ');
                i += 1;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// A sign-in page (Google, Apple, Microsoft): its popup may pass through other hosts on its way
/// back to the service (Google sets its cookies through youtube.com), so it is never sent out.
fn is_sign_in(url: &str) -> bool {
    let host = host_of(url);
    AUTH_HOSTS
        .iter()
        .any(|h| host == *h || host.ends_with(&format!(".{h}")))
}

#[derive(Clone, Debug)]
pub enum Event {
    Badge {
        service: String,
        value: String,
    },
    Notify {
        service: String,
        session: String,
        /// The page's load (notify-shim.js): `index` counts within it.
        page: String,
        index: u64,
        title: String,
        body: String,
    },
    /// A new window: kept inside its service, or a link for the system browser.
    Popup {
        service: String,
        url: String,
        external: bool,
    },
    Download {
        service: String,
        file: String,
        state: String,
    },
    /// The icon of a service's page, as PNG.
    Icon {
        service: String,
        png: Vec<u8>,
    },
    /// The browser exited (it is started again while services want it).
    Exited(String),
    /// A clean sign-in started (the service) or ended (None).
    SignIn(Option<String>),
    Log(String),
}

#[derive(Clone, Debug)]
pub enum Request {
    Reload(String),
    Zoom(String, f64),
    ClickNotification {
        session: String,
        page: String,
        index: u64,
    },
    /// `Browser::sign_in`, `Browser::finish_sign_in`.
    SignIn(String),
    FinishSignIn,
}

pub struct Config {
    pub program: String,
    pub user_data_dir: String,
    pub downloads: String,
    pub socket: String,
    pub flags: Vec<String>,
    /// Chathub's session bus (`busproxy.rs`), so the browser's own parts follow Chathub's light
    /// or dark too; None keeps the desktop's (a snap may reach only the real bus).
    pub bus: Option<String>,
    /// AI agents' way in (Settings → AI agents); idle while that is off.
    pub agents: Bridge,
}

#[derive(Default)]
struct Shared {
    /// browserContextId → service id.
    contexts: HashMap<String, String>,
    /// targetId → (service, session, the service's main page).
    pages: HashMap<String, (String, String, bool)>,
    /// Launched and waiting for its first page, oldest first.
    pending: Vec<String>,
    zoom: HashMap<String, f64>,
    services: Vec<WebService>,
    /// Chathub's light or dark, which every page gets as `prefers-color-scheme`.
    dark: Option<bool>,
}

/// Every page sees `dark` as its `prefers-color-scheme`, whatever the desktop says. The page gets
/// a `change` event, as when the system switches, so chats that follow the system switch at once.
fn color_scheme(wire: &Wire, session: &str, dark: bool) {
    wire.send(
        Some(session),
        "Emulation.setEmulatedMedia",
        json!({ "features": [{
            "name": "prefers-color-scheme",
            "value": if dark { "dark" } else { "light" },
        }] }),
    );
}

impl Shared {
    fn main_session(&self, service: &str) -> Option<String> {
        self.pages
            .values()
            .find(|(s, _, main)| s == service && *main)
            .map(|(_, sid, _)| sid.clone())
    }
    fn targets_of(&self, service: &str) -> Vec<String> {
        self.pages
            .iter()
            .filter(|(_, (s, _, _))| s == service)
            .map(|(t, _)| t.clone())
            .collect()
    }
}

/// The sending half of the CDP pipe. Messages go through a queue to a writer thread, so a
/// browser that stops reading never blocks the caller (the compositor thread, or the reader
/// thread while it holds `Shared`); the writer ends when the last `Wire` is dropped or the pipe
/// breaks.
#[derive(Clone)]
struct Wire {
    out: std::sync::mpsc::Sender<Vec<u8>>,
    next: Arc<std::sync::atomic::AtomicU64>,
}

impl Wire {
    fn new(mut pipe: PipeWriter) -> Wire {
        let (out, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let spawned = std::thread::Builder::new()
            .name("devtools-write".into())
            .spawn(move || {
                for bytes in rx {
                    if let Err(e) = pipe.write_all(&bytes) {
                        eprintln!("[web] write: {e}");
                        return;
                    }
                }
            });
        if let Err(e) = spawned {
            eprintln!("[web] no writer thread, the browser gets no commands: {e}");
        }
        Wire {
            out,
            next: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }

    fn send(&self, session: Option<&str>, method: &str, params: Value) {
        let id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        let mut bytes = serde_json::to_vec(&msg).unwrap_or_default();
        bytes.push(0);
        let _ = self.out.send(bytes);
    }
}

pub type Emit = Arc<dyn Fn(Event) + Send + Sync>;

pub struct Browser {
    cfg: Config,
    child: Option<Child>,
    wire: Option<Wire>,
    shared: Arc<Mutex<Shared>>,
    emit: Emit,
    /// Services that should have a window, and when each was last launched.
    wanted: Vec<WebService>,
    launched: HashMap<String, Instant>,
    restart_at: Option<Instant>,
    quick_exits: u32,
    started: Option<Instant>,
    /// Services waiting for the browser to be up. A launcher started while the browser is still
    /// starting can win the profile's singleton and become the browser itself (one without the
    /// DevTools pipe), and ours would hand over to it and exit.
    queued: Vec<WebService>,
    /// A clean sign-in: the service in a browser without the DevTools pipe, while ours is
    /// stopped (both use one profile folder, which only one browser may hold).
    signin: Option<(String, Child)>,
}

impl Browser {
    pub fn new(cfg: Config, emit: Emit) -> Self {
        Browser {
            cfg,
            child: None,
            wire: None,
            queued: Vec::new(),
            signin: None,
            shared: Arc::default(),
            emit,
            wanted: Vec::new(),
            launched: HashMap::new(),
            restart_at: None,
            quick_exits: 0,
            started: None,
        }
    }

    /// The browser whose windows are the services' (the clean sign-in's while it runs).
    pub fn pid(&self) -> Option<u32> {
        match &self.signin {
            Some((_, c)) => Some(c.id()),
            None => self.child.as_ref().map(Child::id),
        }
    }

    /// The service being signed in to cleanly, if any.
    #[cfg(test)]
    fn signing_in(&self) -> Option<&str> {
        self.signin.as_ref().map(|(id, _)| id.as_str())
    }

    /// Opens the service in a plain browser, one no program drives: sign-in pages that look for
    /// automation (X: "We've temporarily limited your login") see an ordinary Chromium. Ours
    /// stops first, since both need the same profile folder; the other web services pause until
    /// `finish_sign_in`, or until that window closes. The cookies stay in the profile, so ours
    /// starts again signed in.
    pub fn sign_in(&mut self, id: &str) {
        if self.signin.is_some() {
            return;
        }
        let Some(svc) = self.wanted.iter().find(|s| s.id == id).cloned() else {
            return;
        };
        self.halt();
        let mut c = self.command(&svc);
        c.stdout(Stdio::null());
        if std::env::var_os("CHATHUB_DEBUG").is_none() {
            c.stderr(Stdio::null());
        }
        match c.spawn() {
            Ok(child) => {
                eprintln!("[web] {id}: clean sign-in (pid {})", child.id());
                self.signin = Some((id.to_string(), child));
                (self.emit)(Event::SignIn(Some(id.to_string())));
            }
            Err(e) => {
                (self.emit)(Event::Log(format!("cannot start a clean sign-in: {e}")));
                self.restart_at = Some(Instant::now());
            }
        }
    }

    /// Ends the clean sign-in: its browser quits as it would on its own (SIGTERM, so it writes
    /// the cookies out) and ours starts again.
    pub fn finish_sign_in(&mut self) {
        let Some((id, mut child)) = self.signin.take() else {
            return;
        };
        end(&mut child, Duration::from_secs(10));
        eprintln!("[web] {id}: clean sign-in over");
        (self.emit)(Event::SignIn(None));
        self.restart_at = Some(Instant::now());
    }

    /// Stops our browser without starting it again; `wanted` stays.
    fn halt(&mut self) {
        self.cfg.agents.browser_gone();
        if let Some(mut child) = self.child.take() {
            end(&mut child, Duration::from_secs(3));
        }
        self.wire = None;
        {
            let mut sh = self.shared.lock().unwrap();
            sh.pages.clear();
            sh.contexts.clear();
            sh.pending.clear();
        }
        self.launched.clear();
        self.queued.clear();
        self.restart_at = None;
        self.quick_exits = 0;
    }

    /// Which service a browser window belongs to, from its xdg app_id
    /// ("chrome-<page>-<profile directory>"); the profile directory is the service id.
    pub fn service_for_app_id(&self, app_id: &str) -> Option<String> {
        let profile = app_id.rsplit_once('-')?.1;
        self.wanted
            .iter()
            .find(|s| s.id == profile)
            .map(|s| s.id.clone())
    }

    /// Opens the services in `wanted` that have no window and closes those no longer in it.
    pub fn ensure(&mut self, wanted: Vec<WebService>) {
        let gone: Vec<String> = self
            .wanted
            .iter()
            .filter(|s| !wanted.iter().any(|w| w.id == s.id))
            .map(|s| s.id.clone())
            .collect();
        self.shared.lock().unwrap().services = wanted.clone();
        if let Some((id, _)) = &self.signin {
            // The other services wait for the sign-in; turning its own service off ends it.
            let id = id.clone();
            self.wanted = wanted;
            if !self.wanted.iter().any(|w| w.id == id) {
                self.finish_sign_in();
            }
            return;
        }
        for id in gone {
            self.close(&id);
        }
        let new: Vec<WebService> = wanted
            .iter()
            .filter(|w| !self.wanted.iter().any(|s| s.id == w.id))
            .cloned()
            .collect();
        self.wanted = wanted;
        for svc in new {
            self.launch(&svc);
        }
    }

    fn command(&self, svc: &WebService) -> Command {
        let mut c = Command::new(&self.cfg.program);
        c.arg("--ozone-platform=wayland")
            .arg(format!("--user-data-dir={}", self.cfg.user_data_dir))
            .arg(format!("--profile-directory={}", svc.id))
            .args(LEAN_FLAGS)
            .args(&self.cfg.flags)
            .arg(format!("--app={}", svc.url))
            .env("WAYLAND_DISPLAY", &self.cfg.socket)
            .env_remove("DISPLAY")
            .env("XDG_SESSION_TYPE", "wayland")
            .stdin(Stdio::null());
        if let Some(bus) = &self.cfg.bus {
            c.env("DBUS_SESSION_BUS_ADDRESS", bus);
        }
        crate::supervisor::die_with_parent(&mut c);
        c
    }

    /// The browser answers: its first page is attached (or it has had long enough).
    fn ready(&self) -> bool {
        self.child.is_some()
            && (!self.shared.lock().unwrap().pages.is_empty()
                || self
                    .started
                    .is_some_and(|t| t.elapsed() > Duration::from_secs(10)))
    }

    fn launch(&mut self, svc: &WebService) {
        self.launched.insert(svc.id.clone(), Instant::now());
        if self.child.is_some() && !self.ready() {
            if !self.queued.iter().any(|q| q.id == svc.id) {
                self.queued.push(svc.clone());
            }
            return;
        }
        self.shared.lock().unwrap().pending.push(svc.id.clone());
        if self.child.is_some() {
            // The running browser takes the new profile's window; this launcher exits.
            let mut c = self.command(svc);
            c.stdout(Stdio::null()).stderr(Stdio::null());
            match c.spawn() {
                Ok(mut launcher) => {
                    let _ = std::thread::Builder::new()
                        .name("web-launcher".into())
                        .spawn(move || launcher.wait());
                }
                Err(e) => (self.emit)(Event::Log(format!("cannot open {}: {e}", svc.id))),
            }
            return;
        }
        let mut c = self.command(svc);
        c.stdout(Stdio::null());
        if std::env::var_os("CHATHUB_DEBUG").is_none() {
            c.stderr(Stdio::null());
        }
        let pipes = match pipe(&mut c) {
            Ok(p) => p,
            Err(e) => {
                (self.emit)(Event::Log(format!("devtools pipe: {e}")));
                return;
            }
        };
        match c.spawn() {
            Ok(child) => {
                self.child = Some(child);
                self.started = Some(Instant::now());
                self.wire = Some(start(
                    pipes,
                    self.cfg.downloads.clone(),
                    self.shared.clone(),
                    self.emit.clone(),
                    self.cfg.agents.clone(),
                ));
            }
            Err(e) => {
                (self.emit)(Event::Log(format!(
                    "cannot start {}: {e}",
                    self.cfg.program
                )));
                self.restart_at = Some(Instant::now() + Duration::from_secs(5));
            }
        }
    }

    /// Closes the service's windows (hibernation, or the service turned off).
    pub fn close(&mut self, id: &str) {
        self.launched.remove(id);
        self.queued.retain(|q| q.id != id);
        let targets = {
            let mut sh = self.shared.lock().unwrap();
            sh.pending.retain(|p| p != id);
            sh.targets_of(id)
        };
        if let Some(w) = &self.wire {
            for t in targets {
                w.send(None, "Target.closeTarget", json!({ "targetId": t }));
            }
        }
    }

    pub fn request(&mut self, r: Request) {
        match r {
            Request::SignIn(id) => return self.sign_in(&id),
            Request::FinishSignIn => return self.finish_sign_in(),
            _ => {}
        }
        let Some(w) = self.wire.clone() else { return };
        let sh = self.shared.lock().unwrap();
        match r {
            Request::Reload(id) => {
                if let Some(sid) = sh.main_session(&id) {
                    w.send(Some(&sid), "Page.reload", json!({}));
                }
            }
            Request::Zoom(id, z) => {
                drop(sh);
                let mut sh = self.shared.lock().unwrap();
                sh.zoom.insert(id.clone(), z);
                if let Some(sid) = sh.main_session(&id) {
                    w.send(
                        Some(&sid),
                        "Runtime.evaluate",
                        json!({ "expression": zoom_js(z) }),
                    );
                }
            }
            Request::ClickNotification {
                session,
                page,
                index,
            } => {
                let page = serde_json::to_string(&page).unwrap_or_default();
                let js = format!(
                    "(() => {{ if (window.__chathubPage !== {page}) return 'gone'; \
                     const n = (window.__chathubNotes || [])[{index}]; \
                     if (!n) return 'gone'; window.focus(); \
                     const e = new Event('click'); n.dispatchEvent(e); \
                     if (typeof n.onclick === 'function') n.onclick(e); return 'clicked'; }})()"
                );
                w.send(
                    Some(&session),
                    "Runtime.evaluate",
                    json!({ "expression": js, "userGesture": true }),
                );
            }
            Request::SignIn(_) | Request::FinishSignIn => {}
        }
    }

    /// Light or dark for every page, open now or later.
    pub fn set_dark(&mut self, dark: bool) {
        let mut sh = self.shared.lock().unwrap();
        if sh.dark == Some(dark) {
            return;
        }
        sh.dark = Some(dark);
        if let Some(w) = &self.wire {
            for (_, sid, _) in sh.pages.values() {
                color_scheme(w, sid, dark);
            }
        }
    }

    pub fn set_zoom(&mut self, id: &str, z: f64) {
        let known = self.shared.lock().unwrap().zoom.get(id).copied();
        if known != Some(z) {
            self.request(Request::Zoom(id.to_string(), z));
            self.shared.lock().unwrap().zoom.insert(id.to_string(), z);
        }
    }

    /// The browser exited: start it again while services want it. A service whose window went
    /// away (the page closed itself) opens again.
    pub fn tick(&mut self) {
        if let Some((_, child)) = &mut self.signin {
            if !matches!(child.try_wait(), Ok(None)) {
                // Its window closed (the page closed it, or it crashed).
                self.finish_sign_in();
            }
            return;
        }
        if let Some(child) = &mut self.child {
            if let Ok(Some(status)) = child.try_wait() {
                self.child = None;
                self.wire = None;
                self.cfg.agents.browser_gone();
                let quick = self
                    .started
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(8));
                self.quick_exits = if quick { self.quick_exits + 1 } else { 0 };
                {
                    let mut sh = self.shared.lock().unwrap();
                    sh.pages.clear();
                    sh.contexts.clear();
                    sh.pending.clear();
                }
                self.launched.clear();
                self.queued.clear();
                (self.emit)(Event::Exited(format!("browser exited ({status})")));
                if !self.wanted.is_empty() && self.quick_exits < 3 {
                    self.restart_at = Some(Instant::now() + Duration::from_secs(2));
                }
            }
        }
        if self.restart_at.is_some_and(|t| Instant::now() >= t) {
            self.restart_at = None;
            let wanted = std::mem::take(&mut self.wanted);
            self.ensure(wanted);
            return;
        }
        if self.child.is_none() {
            return;
        }
        if !self.queued.is_empty() {
            if !self.ready() {
                return;
            }
            for svc in std::mem::take(&mut self.queued) {
                if self.wanted.iter().any(|w| w.id == svc.id) {
                    self.launch(&svc);
                }
            }
        }
        let missing: Vec<WebService> = {
            let sh = self.shared.lock().unwrap();
            self.wanted
                .iter()
                .filter(|s| sh.main_session(&s.id).is_none())
                .filter(|s| {
                    self.launched
                        .get(&s.id)
                        .is_none_or(|t| t.elapsed() > Duration::from_secs(20))
                })
                .cloned()
                .collect()
        };
        for svc in missing {
            self.launch(&svc);
        }
    }

    pub fn stop(&mut self) {
        self.wanted.clear();
        if let Some((_, mut child)) = self.signin.take() {
            end(&mut child, Duration::from_secs(3));
        }
        self.halt();
    }
}

/// SIGTERM, then SIGKILL if it is still there after `grace`.
fn end(child: &mut Child, grace: Duration) {
    crate::supervisor::terminate(child.id());
    let until = Instant::now() + grace;
    while Instant::now() < until {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Standard base64 (as `canvas.toDataURL` writes it), or None if it is not.
fn base64(s: &str) -> Option<Vec<u8>> {
    let value = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let s = s.trim_end_matches('=').as_bytes();
    if s.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    for chunk in s.chunks(4) {
        let mut n = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            n |= u32::from(value(c)?) << (18 - 6 * i);
        }
        let bytes = n.to_be_bytes();
        out.extend_from_slice(&bytes[1..chunk.len()]);
    }
    Some(out)
}

fn zoom_js(z: f64) -> String {
    format!(
        "(() => {{ try {{ localStorage.setItem('__chathubZoom', '{z}'); }} catch (e) {{}} \
         document.documentElement.style.zoom = {z} === 1 ? '' : '{z}'; }})()"
    )
}

/// The browser's ends of the pipes, held until the child has them.
struct Pipes {
    child_in: PipeReader,
    child_out: PipeWriter,
    ours_w: PipeWriter,
    ours_r: PipeReader,
}

fn pipe(cmd: &mut Command) -> std::io::Result<Pipes> {
    let (child_in, ours_w) = std::io::pipe()?;
    let (ours_r, child_out) = std::io::pipe()?;
    let (a, b) = (child_in.as_raw_fd(), child_out.as_raw_fd());
    cmd.arg("--remote-debugging-pipe");
    // SAFETY: only async-signal-safe libc calls between fork and exec. Both ends move above 10
    // first, so neither can be overwritten by the other's dup2, and dup2 clears close-on-exec.
    unsafe {
        cmd.pre_exec(move || {
            let na = libc::fcntl(a, libc::F_DUPFD, 10);
            let nb = libc::fcntl(b, libc::F_DUPFD, 10);
            if na < 0 || nb < 0 || libc::dup2(na, 3) < 0 || libc::dup2(nb, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            libc::close(na);
            libc::close(nb);
            Ok(())
        });
    }
    Ok(Pipes {
        child_in,
        child_out,
        ours_w,
        ours_r,
    })
}

fn start(
    p: Pipes,
    downloads: String,
    shared: Arc<Mutex<Shared>>,
    emit: Emit,
    agents: Bridge,
) -> Wire {
    // The child has its copies now; ours must close, or EOF never comes when it exits.
    drop(p.child_in);
    drop(p.child_out);
    let wire = Wire::new(p.ours_w);
    // Agents' commands share the pipe; the page an agent drives is matched to its service.
    agents.browser_up(wire.out.clone(), {
        let shared = shared.clone();
        Arc::new(move |target: &str| {
            let sh = shared.lock().unwrap();
            let (service, _, _) = sh.pages.get(target)?;
            sh.services.iter().find(|s| &s.id == service).cloned()
        })
    });
    wire.send(
        None,
        "Target.setDiscoverTargets",
        json!({ "discover": true }),
    );
    wire.send(
        None,
        "Target.setAutoAttach",
        json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true }),
    );
    let _ = std::fs::create_dir_all(&downloads);
    wire.send(
        None,
        "Browser.setDownloadBehavior",
        json!({ "behavior": "allow", "downloadPath": downloads, "eventsEnabled": true }),
    );
    let w = wire.clone();
    let reader = BufReader::new(p.ours_r);
    let _ = std::thread::Builder::new()
        .name("devtools".into())
        .spawn(move || read_loop(reader, w, shared, emit, agents));
    wire
}

fn read_loop(
    mut r: BufReader<PipeReader>,
    wire: Wire,
    shared: Arc<Mutex<Shared>>,
    emit: Emit,
    agents: Bridge,
) {
    let mut downloads: HashMap<String, (String, String)> = HashMap::new();
    let mut unknown: HashSet<String> = HashSet::new();
    // Popups kept inside on their first page: their later pages are checked too.
    let mut followed: HashSet<String> = HashSet::new();
    let mut buf = Vec::new();
    let debug = std::env::var_os("CHATHUB_DEBUG").is_some();
    loop {
        buf.clear();
        match r.read_until(0, &mut buf) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if buf.last() == Some(&0) {
            buf.pop();
        }
        let Ok(msg) = serde_json::from_slice::<Value>(&buf) else {
            continue;
        };
        if agents.route(&msg) {
            continue;
        }
        if let Some(err) = msg.get("error") {
            if debug {
                eprintln!("[web] error reply {}: {err}", msg["id"]);
            }
            continue;
        }
        let Some(method) = msg["method"].as_str() else {
            continue;
        };
        let p = &msg["params"];
        let session = msg["sessionId"].as_str().unwrap_or_default().to_string();
        let mut sh = shared.lock().unwrap();
        // Chathub listens on the pipe's own session and its pages' sessions. Anything else (an
        // agent's session after the agent left) must not pass for a page's badge or window.
        if !session.is_empty() && !sh.pages.values().any(|(_, s, _)| *s == session) {
            // A target attached there may wait for a debugger: let it run, never take it on.
            if method == "Target.attachedToTarget"
                && p["waitingForDebugger"] == true
                && let Some(child) = p["sessionId"].as_str()
            {
                wire.send(Some(child), "Runtime.runIfWaitingForDebugger", json!({}));
            }
            continue;
        }
        match method {
            "Target.attachedToTarget" => {
                let info = &p["targetInfo"];
                let sid = p["sessionId"].as_str().unwrap_or_default().to_string();
                if info["type"] != "page" {
                    // Workers, iframes: let them run, nothing to inject.
                    wire.send(Some(&sid), "Runtime.runIfWaitingForDebugger", json!({}));
                    continue;
                }
                let url = info["url"].as_str().unwrap_or_default().to_string();
                let tid = info["targetId"].as_str().unwrap_or_default().to_string();
                let ctx = info["browserContextId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                // Each profile (browser context) is one service, and its first page is the
                // service itself. Any later page is a new window: window.open() or a
                // target=_blank link (no openerId: noopener is the default).
                let service = match sh.contexts.get(&ctx).cloned() {
                    Some(s) => s,
                    None => {
                        let by_url = sh
                            .services
                            .iter()
                            .find(|s| sh.pending.contains(&s.id) && s.owns_first_page(&url))
                            .map(|s| s.id.clone());
                        let Some(s) = by_url.or_else(|| sh.pending.first().cloned()) else {
                            // Nothing launched it: let it be.
                            wire.send(Some(&sid), "Runtime.runIfWaitingForDebugger", json!({}));
                            continue;
                        };
                        sh.pending.retain(|p| p != &s);
                        sh.contexts.insert(ctx.clone(), s.clone());
                        s
                    }
                };
                let main = sh.main_session(&service).is_none();
                if !main {
                    let svc = sh.services.iter().find(|s| s.id == service).cloned();
                    let dest = destination(&url);
                    if url.is_empty() || url == "about:blank" {
                        unknown.insert(tid.clone());
                    } else if svc.is_some_and(|s| !s.keeps_inside(&dest)) {
                        emit(Event::Popup {
                            service,
                            url: dest,
                            external: true,
                        });
                        wire.send(None, "Target.closeTarget", json!({ "targetId": tid }));
                        continue;
                    } else {
                        if !is_sign_in(&url) {
                            followed.insert(tid.clone());
                        }
                        emit(Event::Popup {
                            service: service.clone(),
                            url: url.clone(),
                            external: false,
                        });
                    }
                }
                sh.pages.insert(tid, (service.clone(), sid.clone(), main));
                wire.send(Some(&sid), "Runtime.enable", json!({}));
                wire.send(Some(&sid), "Page.enable", json!({}));
                wire.send(
                    Some(&sid),
                    "Page.addScriptToEvaluateOnNewDocument",
                    json!({ "source": format!("{SHIM}\n{BADGE}\n{DROP}") }),
                );
                // Before the page's first script, so it starts in the right scheme.
                if let Some(dark) = sh.dark {
                    color_scheme(&wire, &sid, dark);
                }
                if let Some(z) = sh.zoom.get(&service).copied().filter(|_| main) {
                    wire.send(
                        Some(&sid),
                        "Runtime.evaluate",
                        json!({ "expression": zoom_js(z) }),
                    );
                }
                if p["waitingForDebugger"].as_bool() == Some(true) {
                    wire.send(Some(&sid), "Runtime.runIfWaitingForDebugger", json!({}));
                } else {
                    // The --app page existed before we attached; load it again with the scripts.
                    wire.send(Some(&sid), "Page.reload", json!({}));
                }
                emit(Event::Log(format!("{service}: attached {}", short(&url))));
            }
            "Target.targetInfoChanged" => {
                let info = &p["targetInfo"];
                let tid = info["targetId"].as_str().unwrap_or_default().to_string();
                let url = info["url"].as_str().unwrap_or_default();
                if url.is_empty() || url == "about:blank" {
                    continue;
                }
                // A popup's first page (it opened blank), or a later one of a popup kept inside
                // (a page of the service's that leaves for a link): outside, it goes to the
                // browser and the popup closes, as it would have had it opened there.
                let first = unknown.remove(&tid);
                if !first && !followed.contains(&tid) {
                    continue;
                }
                // A popup of the service's that moves on to sign in is left to the sign-in.
                if !first && is_sign_in(url) {
                    followed.remove(&tid);
                    continue;
                }
                let Some((service, _, _)) = sh.pages.get(&tid).cloned() else {
                    continue;
                };
                let svc = sh.services.iter().find(|s| s.id == service).cloned();
                let dest = destination(url);
                let external = svc.is_some_and(|s| !s.keeps_inside(&dest));
                if external {
                    followed.remove(&tid);
                    emit(Event::Popup {
                        service,
                        url: dest,
                        external: true,
                    });
                    wire.send(None, "Target.closeTarget", json!({ "targetId": tid }));
                } else if first {
                    if !is_sign_in(url) {
                        followed.insert(tid.clone());
                    }
                    emit(Event::Popup {
                        service,
                        url: url.to_string(),
                        external: false,
                    });
                }
            }
            "Target.detachedFromTarget" | "Target.targetDestroyed" => {
                let tid = p["targetId"].as_str().map(str::to_string).or_else(|| {
                    let sid = p["sessionId"].as_str()?;
                    sh.pages
                        .iter()
                        .find(|(_, (_, s, _))| s == sid)
                        .map(|(t, _)| t.clone())
                });
                if let Some(tid) = tid {
                    sh.pages.remove(&tid);
                    unknown.remove(&tid);
                    followed.remove(&tid);
                }
            }
            "Runtime.consoleAPICalled" => {
                let Some(text) = p["args"][0]["value"].as_str() else {
                    continue;
                };
                let service = sh
                    .pages
                    .values()
                    .find(|(_, s, _)| *s == session)
                    .map(|(svc, _, _)| svc.clone())
                    .unwrap_or_default();
                if let Some(v) = text.strip_prefix("chathub:badge:") {
                    emit(Event::Badge {
                        service,
                        value: v.to_string(),
                    });
                } else if let Some(j) = text.strip_prefix("chathub:notify:") {
                    let n: Value = serde_json::from_str(j).unwrap_or_default();
                    emit(Event::Notify {
                        service,
                        session: session.clone(),
                        page: n["page"].as_str().unwrap_or_default().to_string(),
                        index: n["index"].as_u64().unwrap_or(0),
                        title: n["title"].as_str().unwrap_or_default().to_string(),
                        body: n["body"].as_str().unwrap_or_default().to_string(),
                    });
                } else if let Some(v) = text.strip_prefix("chathub:log:") {
                    emit(Event::Log(format!("{service}: {v}")));
                } else if let Some(v) = text.strip_prefix("chathub:icon:data:image/png;base64,") {
                    // Only the service's own page names its icon, not a popup it opened.
                    let main = sh.pages.values().any(|(_, s, m)| *s == session && *m);
                    if let Some(png) = base64(v).filter(|_| main) {
                        emit(Event::Icon { service, png });
                    }
                }
            }
            "Browser.downloadWillBegin" => {
                let file = p["suggestedFilename"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let frame = p["frameId"].as_str().unwrap_or_default();
                let service = sh
                    .pages
                    .get(frame)
                    .map(|(s, _, _)| s.clone())
                    .unwrap_or_default();
                downloads.insert(
                    p["guid"].as_str().unwrap_or_default().to_string(),
                    (service.clone(), file.clone()),
                );
                emit(Event::Download {
                    service,
                    file,
                    state: "started".into(),
                });
            }
            "Browser.downloadProgress" => {
                let state = p["state"].as_str().unwrap_or_default();
                if state != "inProgress" {
                    let (service, file) = downloads
                        .remove(p["guid"].as_str().unwrap_or_default())
                        .unwrap_or_default();
                    emit(Event::Download {
                        service,
                        file,
                        state: state.to_string(),
                    });
                }
            }
            _ => {}
        }
    }
}

fn short(url: &str) -> String {
    url.chars().take(60).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svc(id: &str, url: &str, hosts: &[&str]) -> WebService {
        WebService {
            id: id.into(),
            url: url.into(),
            hosts: hosts.iter().map(|h| h.to_string()).collect(),
        }
    }

    #[test]
    fn reads_the_icons_base64() {
        assert_eq!(base64("aGVsbG8=").as_deref(), Some(&b"hello"[..]));
        assert_eq!(base64("aGk").as_deref(), Some(&b"hi"[..]));
        assert_eq!(
            base64("iVBORw0KGgo=").as_deref(),
            Some(&b"\x89PNG\r\n\x1a\n"[..])
        );
        assert_eq!(base64("").as_deref(), Some(&b""[..]));
        assert_eq!(base64("a"), None);
        assert_eq!(base64("a*bc"), None);
    }

    #[test]
    fn keeps_service_pages_inside() {
        let wa = svc("whatsapp", "https://web.whatsapp.com/", &["whatsapp.com"]);
        assert!(wa.keeps_inside("https://web.whatsapp.com/send?phone=1"));
        assert!(wa.keeps_inside("https://accounts.google.com/o/oauth2"));
        assert!(wa.keeps_inside("about:blank"));
        assert!(!wa.keeps_inside("https://github.com/"));
        assert!(!wa.keeps_inside("https://notwhatsapp.com/"));
        assert!(!wa.keeps_inside("file:///etc/passwd"));
        let local = svc("messenger", "file:///tmp/t/index.html", &[]);
        assert!(local.keeps_inside("file:///tmp/t/popup.html"));
        assert!(!local.keeps_inside("https://example.com/"));
    }

    #[test]
    fn sees_through_the_link_shim() {
        // As Messenger writes a chat's link (seen in Chathub's Messenger history).
        assert_eq!(
            destination("https://l.messenger.com/l.php?u=https%3A%2F%2Fbahao.site%2F&h=AUBHnnh-b1"),
            "https://bahao.site/"
        );
        assert_eq!(
            destination(
                "https://l.facebook.com/l.php?h=x&u=https%3A%2F%2Fa.example%2Fp%3Fq%3D1%26r%3D2#f"
            ),
            "https://a.example/p?q=1&r=2"
        );
        assert_eq!(
            destination(
                "https://lm.facebook.com/l.php?u=https%3A%2F%2Fvi.wikipedia.org%2Fwiki%2FH%C3%A0_N%E1%BB%99i"
            ),
            "https://vi.wikipedia.org/wiki/Hà_Nội"
        );
        // Where l.messenger.com sends a link it cannot vouch for (seen in the links UI test).
        assert_eq!(
            destination(
                "https://www.facebook.com/flx/warn/?u=https%3A%2F%2Fexample.com%2Fshared%3Fa%3D1%26b%3D2&h=AUC"
            ),
            "https://example.com/shared?a=1&b=2"
        );
        // Anything else is itself: another path or host, no link, a broken escape.
        for url in [
            "https://l.messenger.com/other?u=https%3A%2F%2Fa.example%2F",
            "https://evil.example/l.php?u=https%3A%2F%2Fa.example%2F",
            "https://www.facebook.com/l.php?u=https%3A%2F%2Fa.example%2F",
            "https://l.messenger.com.evil.example/l.php?u=https%3A%2F%2Fa.example%2F",
            "http://l.messenger.com/l.php?u=https%3A%2F%2Fa.example%2F",
            "https://l.messenger.com/l.php?h=x",
            "https://l.messenger.com/l.php?u=%FF",
            "https://www.messenger.com/t/1",
        ] {
            assert_eq!(destination(url), url);
        }
        assert_eq!(percent_decode("a+b%2"), Some("a b%2".into()));
        // "+1" is no hex escape, though u8::from_str_radix would read it as one.
        assert_eq!(percent_decode("%+1"), Some("% 1".into()));
        // The shim's own host stays inside Messenger; where it leads does not.
        let messenger = svc(
            "messenger",
            "https://www.messenger.com/",
            &["messenger.com"],
        );
        let shim = "https://l.messenger.com/l.php?u=https%3A%2F%2Fbahao.site%2F&h=A";
        assert!(messenger.keeps_inside(shim));
        assert!(!messenger.keeps_inside(&destination(shim)));
        let inner = "https://l.messenger.com/l.php?u=https%3A%2F%2Fwww.messenger.com%2Ft%2F1";
        assert!(messenger.keeps_inside(&destination(inner)));
    }

    #[test]
    fn knows_sign_in_pages() {
        assert!(is_sign_in("https://accounts.google.com/o/oauth2/auth"));
        assert!(is_sign_in("https://appleid.apple.com/auth/authorize"));
        assert!(!is_sign_in("https://www.messenger.com/groupcall/1"));
        assert!(!is_sign_in("https://accounts.google.com.evil.example/"));
    }

    #[test]
    fn maps_windows_to_services_by_profile() {
        let emit: Emit = Arc::new(|_| {});
        let mut b = Browser::new(
            Config {
                program: "true".into(),
                user_data_dir: "/nonexistent".into(),
                downloads: "/nonexistent".into(),
                socket: "x".into(),
                flags: vec![],
                bus: None,
                agents: Bridge::default(),
            },
            emit,
        );
        b.wanted = vec![
            svc("messenger", "https://www.messenger.com/", &[]),
            svc("x", "https://x.com/messages", &[]),
        ];
        assert_eq!(
            b.service_for_app_id("chrome-www.messenger.com__-messenger")
                .as_deref(),
            Some("messenger")
        );
        assert_eq!(
            b.service_for_app_id("chrome-x.com__messages-x").as_deref(),
            Some("x")
        );
        assert_eq!(b.service_for_app_id("chrome-x.com__messages-Default"), None);
        assert_eq!(b.service_for_app_id("chromium"), None);
        b.child = None;
    }

    /// A stand-in browser that logs each start ("pid args") and stays up until told to quit.
    fn fake_browser(name: &str) -> (Browser, std::path::PathBuf, Arc<Mutex<Vec<String>>>) {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::testutil::tempdir(name);
        let log = dir.join("starts");
        let program = dir.join("chromium");
        std::fs::write(
            &program,
            format!(
                "#!/bin/sh\necho \"$$ $*\" >> '{}'\nexec sleep 30\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let emit: Emit = Arc::new({
            let events = events.clone();
            move |ev| {
                if let Event::SignIn(id) = ev {
                    events.lock().unwrap().push(format!("{id:?}"));
                }
            }
        });
        let b = Browser::new(
            Config {
                program: program.display().to_string(),
                user_data_dir: dir.join("web").display().to_string(),
                downloads: dir.display().to_string(),
                socket: "wayland-test".into(),
                flags: vec![],
                bus: None,
                agents: Bridge::default(),
            },
            emit,
        );
        (b, log, events)
    }

    fn starts(log: &std::path::Path, n: usize) -> Vec<String> {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let lines: Vec<String> = std::fs::read_to_string(log)
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect();
            if lines.len() >= n || Instant::now() > until {
                return lines;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn alive(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| {
            !s.rsplit(')')
                .next()
                .unwrap_or("")
                .trim_start()
                .starts_with('Z')
        })
    }

    fn two_services() -> Vec<WebService> {
        vec![
            svc("x", "https://x.com/messages", &[]),
            svc("messenger", "https://www.messenger.com/", &[]),
        ]
    }

    #[test]
    fn signs_in_with_a_browser_nothing_drives() {
        let (mut b, log, events) = fake_browser("signin");
        b.ensure(two_services());
        let first = starts(&log, 1);
        assert!(first[0].contains("--remote-debugging-pipe"), "{first:?}");
        let ours = b.pid().unwrap();

        b.request(Request::SignIn("x".into()));
        assert_eq!(b.signing_in(), Some("x"));
        assert!(
            !alive(ours),
            "our browser holds the profile folder until it is stopped"
        );
        let lines = starts(&log, 2);
        assert_eq!(lines.len(), 2, "{lines:?}");
        let clean = &lines[1];
        assert!(clean.contains("--profile-directory=x"), "{clean}");
        assert!(clean.contains("--app=https://x.com/messages"), "{clean}");
        assert!(
            !clean.contains("remote-debugging"),
            "the sign-in browser is driven: {clean}"
        );
        let clean_pid: u32 = clean.split(' ').next().unwrap().parse().unwrap();
        assert_eq!(
            b.pid(),
            Some(clean_pid),
            "its windows go to the service's pane"
        );

        // Nothing else starts meanwhile: a second browser would take the profile folder.
        b.ensure(two_services());
        b.tick();
        std::thread::sleep(Duration::from_millis(300));
        b.tick();
        assert_eq!(starts(&log, 3).len(), 2);

        b.request(Request::FinishSignIn);
        assert_eq!(b.signing_in(), None);
        assert!(!alive(clean_pid));
        b.tick();
        let lines = starts(&log, 3);
        assert_eq!(lines.len(), 3, "our browser starts again: {lines:?}");
        assert!(lines[2].contains("--remote-debugging-pipe"), "{lines:?}");
        assert_eq!(
            *events.lock().unwrap(),
            vec!["Some(\"x\")".to_string(), "None".to_string()]
        );
        b.stop();
    }

    #[test]
    fn closing_the_sign_in_window_ends_it() {
        let (mut b, log, events) = fake_browser("signin-closed");
        b.ensure(two_services());
        starts(&log, 1);
        b.request(Request::SignIn("x".into()));
        starts(&log, 2);
        let clean_pid = b.pid().unwrap();
        crate::supervisor::terminate(clean_pid);
        let until = Instant::now() + Duration::from_secs(5);
        while b.signing_in().is_some() && Instant::now() < until {
            b.tick();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(b.signing_in(), None);
        b.tick();
        let lines = starts(&log, 3);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[2].contains("--remote-debugging-pipe"), "{lines:?}");
        assert_eq!(
            events.lock().unwrap().last().map(String::as_str),
            Some("None")
        );
        b.stop();
    }

    #[test]
    fn turning_the_service_off_ends_its_sign_in() {
        let (mut b, log, _) = fake_browser("signin-off");
        b.ensure(two_services());
        starts(&log, 1);
        b.request(Request::SignIn("x".into()));
        starts(&log, 2);
        let clean_pid = b.pid().unwrap();
        b.ensure(vec![svc("messenger", "https://www.messenger.com/", &[])]);
        assert_eq!(b.signing_in(), None);
        assert!(!alive(clean_pid));
        b.tick();
        let lines = starts(&log, 3);
        assert!(
            lines[2].contains("--profile-directory=messenger"),
            "{lines:?}"
        );
        b.stop();
    }

    #[test]
    fn finds_the_first_page_of_a_service() {
        let m = svc(
            "messenger",
            "https://www.messenger.com/",
            &["messenger.com", "facebook.com"],
        );
        assert!(m.owns_first_page("https://www.messenger.com/"));
        assert!(m.owns_first_page("https://www.facebook.com/login"));
        assert!(!m.owns_first_page("https://accounts.google.com/"));
        let local = svc("x", "file:///tmp/t/index.html", &[]);
        assert!(local.owns_first_page("file:///tmp/t/index.html"));
    }
}
