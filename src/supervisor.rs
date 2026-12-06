//! Starts and watches the native apps (Telegram, Slack, Zalo) as clients of Chathub's
//! compositor: restarts one that crashes, notices a copy already running outside Chathub (the
//! apps run once per user), and keeps a copy that started itself again on Chathub's display
//! (Telegram after an update). A port of the process half of `NativeHost` in the Qt app.

use std::collections::HashMap;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::apps::App;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Stopped,
    Starting,
    Running,
    /// Another copy runs outside Chathub.
    Elsewhere,
    /// Not installed.
    Missing,
    Crashed,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Stopped => "stopped",
            State::Starting => "starting",
            State::Running => "running",
            State::Elsewhere => "elsewhere",
            State::Missing => "missing",
            State::Crashed => "crashed",
        }
    }
}

/// An exit this soon after the start counts as "quick": a hand-over or a crash at launch.
const QUICK: Duration = Duration::from_secs(8);
const RESTART_DELAY: Duration = Duration::from_secs(2);
/// How often an app open outside Chathub is checked for having quit there.
const ELSEWHERE_CHECK: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Running {
    child: Option<Child>,
    state: Option<State>,
    message: String,
    started: Option<Instant>,
    quick_exits: u32,
    stopping: bool,
    /// Stopped on request: stays off until started again.
    held: bool,
    restart_at: Option<Instant>,
    /// Waiting for the copy outside Chathub to go before starting ours.
    take_over_until: Option<Instant>,
    /// When the copies still outside get SIGTERM: asking (`zalo-cli stop`) did not work, or
    /// it only closed zalo-cli's background Zalo and a window copy is left.
    take_over_term_at: Option<Instant>,
    /// When the copy outside Chathub was last looked for.
    elsewhere_checked: Option<Instant>,
    /// Elsewhere because a copy outside was found (not only because the app said so as it
    /// exited): once that copy is gone, the app may move here.
    seen_outside: bool,
    output: Arc<Mutex<Vec<u8>>>,
}

pub struct Supervisor {
    apps: HashMap<String, App>,
    running: HashMap<String, Running>,
    socket: String,
    /// The display's other name for snaps (`wayland-0-…` in $XDG_RUNTIME_DIR); empty: none.
    /// A name, not a path: the Slack snap's launcher looks for the socket at
    /// `$REAL_XDG_RUNTIME_DIR/$WAYLAND_DISPLAY` and falls back to X11 when it is not there.
    snap_socket: String,
    quitting: bool,
}

impl Supervisor {
    pub fn new(apps: Vec<App>, socket: impl Into<String>) -> Self {
        let apps = apps.into_iter().map(|a| (a.id.clone(), a)).collect();
        Supervisor {
            apps,
            running: HashMap::new(),
            socket: socket.into(),
            snap_socket: String::new(),
            quitting: false,
        }
    }

    pub fn set_snap_socket(&mut self, name: String) {
        self.snap_socket = name;
    }

    /// Whether a process's WAYLAND_DISPLAY is Chathub's display, under either name. A snap's
    /// launcher may have made the name a full path.
    fn is_our_display(&self, display: Option<&str>) -> bool {
        let snap = &self.snap_socket;
        display.is_some_and(|d| {
            d == self.socket
                || (!snap.is_empty()
                    && (d == snap
                        || d.strip_suffix(snap.as_str())
                            .is_some_and(|dir| dir.ends_with('/'))))
        })
    }

    pub fn is_native(&self, id: &str) -> bool {
        self.apps.contains_key(id)
    }

    #[cfg(test)]
    pub fn app(&self, id: &str) -> Option<&App> {
        self.apps.get(id)
    }

    pub fn state(&self, id: &str) -> State {
        match self.apps.get(id) {
            Some(app) if !app.missing.is_empty() => State::Missing,
            Some(_) => self
                .running
                .get(id)
                .and_then(|r| r.state)
                .unwrap_or(State::Stopped),
            None => State::Stopped,
        }
    }

    pub fn message(&self, id: &str) -> String {
        match self.apps.get(id) {
            Some(app) if !app.missing.is_empty() => app.missing.clone(),
            _ => self
                .running
                .get(id)
                .map(|r| r.message.clone())
                .unwrap_or_default(),
        }
    }

    pub fn held(&self, id: &str) -> bool {
        self.running.get(id).is_some_and(|r| r.held)
    }

    fn set(&mut self, id: &str, state: State, message: impl Into<String>) {
        let r = self.running.entry(id.to_string()).or_default();
        r.state = Some(state);
        r.message = message.into();
    }

    fn name(id: &str) -> String {
        match id {
            "zalo" => "Zalo".into(),
            "slack" => "Slack".into(),
            "telegram" => "Telegram".into(),
            other => other.into(),
        }
    }

    /// The pids of children Chathub started itself, by service.
    pub fn child_pids(&self) -> HashMap<u32, String> {
        self.running
            .iter()
            .filter_map(|(id, r)| r.child.as_ref().map(|c| (c.id(), id.clone())))
            .collect()
    }

    pub fn start(&mut self, id: &str) {
        let Some(app) = self.apps.get(id).cloned() else {
            return;
        };
        if self.quitting || !app.missing.is_empty() {
            return;
        }
        let r = self.running.entry(id.to_string()).or_default();
        r.held = false;
        r.restart_at = None;
        if r.child.is_some() {
            return;
        }
        // The apps run once per user: a second copy would only bring up the window of the one
        // outside Chathub.
        let outside = self.outside_pids(id);
        if !outside.is_empty() {
            self.mark_elsewhere(id, &outside);
            return;
        }
        if !self.own_pids(id).is_empty() {
            self.set(id, State::Running, "");
            return;
        }
        for arg in &app.args {
            if let Some(dir) = arg.strip_prefix("--user-data-dir=") {
                let _ = std::fs::create_dir_all(dir);
            }
        }
        if let Some(i) = app.args.iter().position(|a| a == "-workdir") {
            if let Some(dir) = app.args.get(i + 1) {
                let _ = std::fs::create_dir_all(dir);
            }
        }
        let mut cmd = Command::new(&app.program);
        cmd.args(&app.args);
        self.environment(&mut cmd, &app);
        die_with_parent(&mut cmd);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        match cmd.spawn() {
            Ok(mut child) => {
                let output = Arc::new(Mutex::new(Vec::new()));
                for pipe in [
                    child
                        .stdout
                        .take()
                        .map(|p| Box::new(p) as Box<dyn Read + Send>),
                    child
                        .stderr
                        .take()
                        .map(|p| Box::new(p) as Box<dyn Read + Send>),
                ]
                .into_iter()
                .flatten()
                {
                    let out = output.clone();
                    let _ = std::thread::Builder::new()
                        .name(format!("{id}-output"))
                        .spawn(move || tail(pipe, out));
                }
                let r = self.running.entry(id.to_string()).or_default();
                r.child = Some(child);
                r.started = Some(Instant::now());
                r.stopping = false;
                r.output = output;
                self.set(id, State::Starting, "");
            }
            Err(e) => self.set(
                id,
                State::Crashed,
                format!("Could not start {}: {e}", app.program),
            ),
        }
    }

    fn mark_elsewhere(&mut self, id: &str, pids: &[u32]) {
        let message = if pids.iter().any(|&p| is_zalo_server(p)) {
            "Zalo is running in the background for zalo-cli.".to_string()
        } else {
            format!("{} is open outside Chathub.", Self::name(id))
        };
        self.set(id, State::Elsewhere, message);
        self.running.entry(id.to_string()).or_default().seen_outside = !pids.is_empty();
    }

    /// The environment of a native app: Chathub's display, Wayland for every toolkit, and the
    /// app's own additions.
    pub fn environment(&self, cmd: &mut Command, app: &App) {
        // The apps' own bus is Chathub's proxy: what they open through xdg-open gets the
        // desktop's back, or it would lose its bus (and quit) when Chathub does.
        match std::env::var_os("DBUS_SESSION_BUS_ADDRESS") {
            Some(bus) => cmd.env("CHATHUB_HOST_DBUS_SESSION_BUS_ADDRESS", bus),
            None => cmd.env_remove("CHATHUB_HOST_DBUS_SESSION_BUS_ADDRESS"),
        };
        if let Ok(host) = std::env::var("WAYLAND_DISPLAY") {
            cmd.env("CHATHUB_HOST_WAYLAND_DISPLAY", host);
            if let Some(dir) = wrapper_dir() {
                let path = std::env::var("PATH").unwrap_or_default();
                cmd.env("PATH", format!("{}:{path}", dir.display()));
            }
        }
        // A snap may connect only to `wayland-<digit>…` sockets.
        let display = if app.snap && !self.snap_socket.is_empty() {
            &self.snap_socket
        } else {
            &self.socket
        };
        cmd.env("WAYLAND_DISPLAY", display)
            .env_remove("DISPLAY")
            .env("XDG_SESSION_TYPE", "wayland")
            .env("GDK_BACKEND", "wayland")
            .env("ELECTRON_OZONE_PLATFORM_HINT", "wayland");
        for (k, v) in &app.env {
            if v.is_empty() {
                cmd.env_remove(k);
            } else {
                if k == "XDG_CONFIG_HOME" {
                    let _ = std::fs::create_dir_all(v);
                }
                cmd.env(k, v);
            }
        }
    }

    /// The app has a window on screen: it runs.
    pub fn mapped(&mut self, id: &str) {
        if self.state(id) == State::Starting {
            self.set(id, State::Running, "");
            if let Some(r) = self.running.get_mut(id) {
                r.quick_exits = 0;
            }
        }
    }

    pub fn stop(&mut self, id: &str) {
        let Some(app) = self.apps.get(id).cloned() else {
            return;
        };
        let own = self.own_pids(id);
        let r = self.running.entry(id.to_string()).or_default();
        r.restart_at = None;
        r.take_over_until = None;
        r.take_over_term_at = None;
        let Some(child) = r.child.as_mut() else {
            // A copy that started itself again on our display.
            for pid in &own {
                terminate(*pid);
            }
            let state = if own.is_empty() {
                State::Stopped
            } else {
                State::Running
            };
            if state == State::Stopped || r.state != Some(State::Elsewhere) {
                r.state = Some(if own.is_empty() {
                    State::Stopped
                } else {
                    State::Running
                });
            }
            r.stopping = !own.is_empty();
            return;
        };
        r.stopping = true;
        let pid = child.id();
        if !app.quit_args.is_empty() {
            let mut cmd = Command::new(&app.program);
            cmd.args(app.args.iter().chain(&app.quit_args));
            self.environment(&mut cmd, &app);
            if spawn_and_reap(cmd) {
                return;
            }
        }
        terminate(pid);
    }

    /// The app runs outside Chathub: closes that copy, then starts the app here. zalo-cli's
    /// background Zalo is stopped through zalo-cli, so it knows; other copies get SIGTERM
    /// (Electron and Telegram quit cleanly on it, as on logout).
    pub fn take_over(&mut self, id: &str) {
        let pids = self.outside_pids(id);
        let asked = pids.iter().any(|&p| is_zalo_server(p))
            && in_path("zalo-cli")
            && spawn_and_reap({
                let mut c = Command::new("zalo-cli");
                c.arg("stop");
                c
            });
        if !asked {
            for pid in &pids {
                terminate(*pid);
            }
        }
        self.set(
            id,
            State::Elsewhere,
            format!("Closing {} outside Chathub…", Self::name(id)),
        );
        let r = self.running.entry(id.to_string()).or_default();
        r.take_over_until = Some(Instant::now() + Duration::from_secs(10));
        r.take_over_term_at = asked.then(|| Instant::now() + Duration::from_secs(5));
        r.held = false;
    }

    pub fn restart(&mut self, id: &str) {
        self.stop(id);
        let r = self.running.entry(id.to_string()).or_default();
        r.stopping = true;
        r.restart_at = Some(Instant::now() + Duration::from_millis(500));
    }

    /// Stops for now (`chathub --stop <app>`): the pane offers to start it again.
    pub fn hold(&mut self, id: &str) {
        self.running.entry(id.to_string()).or_default().held = true;
        self.stop(id);
    }

    pub fn stop_all(&mut self) {
        self.quitting = true;
        let ids: Vec<String> = self.apps.keys().cloned().collect();
        for id in ids {
            self.stop(&id);
        }
    }

    /// Children that exited, restarts that are due, copies that went away. Called a few times
    /// a second. True when a copy outside Chathub went away and its app is stopped here: the
    /// caller starts the apps the user wants on.
    pub fn tick(&mut self) -> bool {
        let mut freed = false;
        let ids: Vec<String> = self.apps.keys().cloned().collect();
        for id in ids {
            let mut exited = None;
            if let Some(r) = self.running.get_mut(&id) {
                if let Some(child) = r.child.as_mut() {
                    if let Ok(Some(status)) = child.try_wait() {
                        r.child = None;
                        exited = Some(status.code());
                    }
                }
            }
            if let Some(code) = exited {
                self.finished(&id, code);
            }
            let Some(r) = self.running.get(&id) else {
                continue;
            };
            let now = Instant::now();
            if r.restart_at.is_some_and(|t| now >= t) {
                self.running.get_mut(&id).unwrap().restart_at = None;
                if matches!(self.state(&id), State::Crashed | State::Stopped) {
                    self.start(&id);
                }
                continue;
            }
            if let Some(until) = r.take_over_until {
                let outside = self.outside_pids(&id);
                if !outside.is_empty() && r.take_over_term_at.is_some_and(|t| now >= t) {
                    self.running.get_mut(&id).unwrap().take_over_term_at = None;
                    for pid in &outside {
                        terminate(*pid);
                    }
                }
                if outside.is_empty() {
                    let r = self.running.get_mut(&id).unwrap();
                    r.take_over_until = None;
                    r.take_over_term_at = None;
                    self.set(&id, State::Stopped, "");
                    self.start(&id);
                } else if now >= until {
                    let r = self.running.get_mut(&id).unwrap();
                    r.take_over_until = None;
                    r.seen_outside = true;
                    self.set(
                        &id,
                        State::Elsewhere,
                        format!("{} did not close.", Self::name(&id)),
                    );
                }
                continue;
            }
            // The copy outside Chathub quit: the app is stopped here, and the caller starts it
            // if the user wants it on (so it moves here by itself, as its pane says).
            if r.child.is_none()
                && r.state == Some(State::Elsewhere)
                && r.seen_outside
                && !r.held
                && !self.quitting
            {
                if r.elsewhere_checked
                    .is_some_and(|t| now < t + ELSEWHERE_CHECK)
                {
                    continue;
                }
                self.running.get_mut(&id).unwrap().elsewhere_checked = Some(now);
                if self.outside_pids(&id).is_empty() {
                    self.running.get_mut(&id).unwrap().seen_outside = false;
                    self.set(&id, State::Stopped, "");
                    freed = true;
                }
                continue;
            }
            // An adopted copy (no child of ours) that went away.
            if r.child.is_none()
                && matches!(r.state, Some(State::Running))
                && self.own_pids(&id).is_empty()
            {
                let stopping = r.stopping;
                self.set(&id, State::Stopped, "");
                if !stopping && !self.quitting && !self.held(&id) {
                    self.running.get_mut(&id).unwrap().restart_at = Some(now + RESTART_DELAY);
                }
            }
        }
        freed
    }

    fn finished(&mut self, id: &str, code: Option<i32>) {
        let r = self.running.get_mut(id).unwrap();
        let quick = r.started.is_some_and(|t| t.elapsed() < QUICK);
        let tail = {
            let out = r.output.lock().unwrap();
            let text = String::from_utf8_lossy(&out).trim().to_string();
            let lines: Vec<&str> = text.lines().collect();
            lines[lines.len().saturating_sub(6)..].join("\n")
        };
        let stopping = r.stopping;
        let restart = r.restart_at.is_some();
        if stopping || self.quitting {
            self.set(id, State::Stopped, "");
            if restart {
                self.running.get_mut(id).unwrap().stopping = false;
            }
            return;
        }
        // It started itself again on Chathub's display: keep that copy.
        if !self.own_pids(id).is_empty() {
            self.running.get_mut(id).unwrap().quick_exits = 0;
            self.set(id, State::Running, "");
            return;
        }
        if quick && code == Some(0) {
            // The apps hand over to a copy already running and exit.
            let outside = self.outside_pids(id);
            if outside.is_empty() {
                // No copy to hand over to (it quit meanwhile): the pane offers Start.
                self.set(id, State::Stopped, "");
            } else {
                self.mark_elsewhere(id, &outside);
            }
            return;
        }
        if quick && tail.contains("zalo-cli stop") {
            self.set(
                id,
                State::Elsewhere,
                "Zalo is running in the background for zalo-cli.",
            );
            return;
        }
        let code = code.map_or("signal".to_string(), |c| c.to_string());
        let r = self.running.get_mut(id).unwrap();
        r.quick_exits = if quick { r.quick_exits + 1 } else { 0 };
        if r.quick_exits >= 3 {
            let detail = if tail.is_empty() {
                String::new()
            } else {
                format!("\n\n{tail}")
            };
            self.set(
                id,
                State::Crashed,
                format!("It keeps quitting (exit {code}).{detail}"),
            );
            return;
        }
        r.restart_at = Some(Instant::now() + RESTART_DELAY);
        self.set(
            id,
            State::Crashed,
            format!("It quit (exit {code}); starting it again."),
        );
    }

    /// Main processes of the app found by executable: on Chathub's display (`ours`) or not.
    fn main_pids(&self, id: &str, ours: bool) -> Vec<u32> {
        let Some(app) = self.apps.get(id) else {
            return Vec::new();
        };
        if app.exe.is_empty() {
            return Vec::new();
        }
        let mine = std::process::id();
        let children: Vec<u32> = self.child_pids().into_keys().collect();
        procs()
            .into_iter()
            .filter(|&pid| pid != mine && !children.contains(&pid))
            .filter(|&pid| exe_matches(pid, &app.exe) && is_main_process_of_mine(pid))
            .filter(|&pid| self.is_our_display(wayland_display(pid).as_deref()) == ours)
            .collect()
    }

    pub fn outside_pids(&self, id: &str) -> Vec<u32> {
        self.main_pids(id, false)
    }

    pub fn own_pids(&self, id: &str) -> Vec<u32> {
        self.main_pids(id, true)
    }

    /// The service of the app that owns a client process (through its parents), or None.
    pub fn service_for_pid(&self, pid: u32) -> Option<String> {
        let children = self.child_pids();
        let mut p = pid;
        for _ in 0..32 {
            if let Some(id) = children.get(&p) {
                return Some(id.clone());
            }
            for (id, app) in &self.apps {
                if !app.exe.is_empty() && exe_matches(p, &app.exe) {
                    return Some(id.clone());
                }
            }
            match parent_of(p) {
                Some(pp) if pp > 1 => p = pp,
                _ => break,
            }
        }
        None
    }
}

/// How long the apps get to quit on SIGTERM when Chathub quits, before SIGKILL.
const KILL_AFTER: Duration = Duration::from_secs(2);

impl Drop for Supervisor {
    /// The last resort when Chathub quits: SIGTERM, then SIGKILL for an app that ignores it (a
    /// hung Electron, a "really quit?" prompt), so quitting never waits on an app for long.
    fn drop(&mut self) {
        let mut children: Vec<Child> = self
            .running
            .values_mut()
            .filter_map(|r| r.child.take())
            .collect();
        for child in &children {
            terminate(child.id());
        }
        let until = Instant::now() + KILL_AFTER;
        while !children.is_empty() && Instant::now() < until {
            children.retain_mut(|c| !matches!(c.try_wait(), Ok(Some(_))));
            std::thread::sleep(Duration::from_millis(50));
        }
        for mut child in children {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn tail(mut pipe: Box<dyn Read + Send>, out: Arc<Mutex<Vec<u8>>>) {
    let mut buf = [0u8; 4096];
    while let Ok(n) = pipe.read(&mut buf) {
        if n == 0 {
            break;
        }
        let mut o = out.lock().unwrap();
        o.extend_from_slice(&buf[..n]);
        if o.len() > 8192 {
            let cut = o.len() - 8192;
            o.drain(..cut);
        }
    }
}

/// A directory with an `xdg-open` for the apps: the apps see Chathub's display, but the links
/// they open belong in the desktop's browser, so it runs the real one on the desktop's display.
/// With `CHATHUB_DESKTOP=log` (tests) it only prints the link: a test never opens a browser.
fn wrapper_dir() -> Option<&'static std::path::Path> {
    static DIR: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        use std::os::unix::fs::PermissionsExt;
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from)?;
        let log = std::env::var("CHATHUB_DESKTOP").is_ok_and(|v| v == "log");
        // Its own directory: a test run never rewrites the wrapper a real Chathub's apps use.
        let dir = runtime
            .join("chathub-rune")
            .join(if log { "bin-log" } else { "bin" });
        let script = if log {
            "#!/bin/sh\n# Written by Chathub (CHATHUB_DESKTOP=log): links are only printed.\n\
             echo \"[desktop] app opens $*\" >&2\n"
                .to_string()
        } else {
            // Never a wrapper itself (Chathub started from one of its own apps, or the Qt one's).
            let real = std::env::var_os("PATH")
                .into_iter()
                .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
                .filter(|d| {
                    !d.starts_with(runtime.join("chathub-rune"))
                        && !d.starts_with(runtime.join("chathub"))
                })
                .map(|d| d.join("xdg-open"))
                .find(|f| f.is_file())?;
            format!(
                "#!/bin/sh\n# Written by Chathub: open links from its apps on the desktop.\n\
                 if [ -n \"${{CHATHUB_HOST_DBUS_SESSION_BUS_ADDRESS+x}}\" ]; then\n\
                 \x20 export DBUS_SESSION_BUS_ADDRESS=\"$CHATHUB_HOST_DBUS_SESSION_BUS_ADDRESS\"\n\
                 else\n\
                 \x20 unset DBUS_SESSION_BUS_ADDRESS\n\
                 fi\n\
                 WAYLAND_DISPLAY=\"$CHATHUB_HOST_WAYLAND_DISPLAY\" exec '{}' \"$@\"\n",
                real.display().to_string().replace('\'', r"'\''")
            )
        };
        std::fs::create_dir_all(&dir).ok()?;
        let tmp = dir.join(format!("xdg-open.{}", std::process::id()));
        std::fs::write(&tmp, script).ok()?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o700)).ok()?;
        std::fs::rename(&tmp, dir.join("xdg-open")).ok()?;
        Some(dir)
    })
    .as_deref()
}

/// The child gets SIGTERM if Chathub dies without stopping it (a crash, SIGKILL, the end of a
/// headless run): no app or browser is left behind on a display that is gone.
pub fn die_with_parent(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: prctl is async-signal-safe and touches only the child between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
}

pub fn terminate(pid: u32) {
    // SAFETY: plain kill(2) on a pid we found; a stale pid fails with ESRCH.
    unsafe {
        libc::kill(pid as i32, libc::SIGTERM);
    }
}

fn procs() -> Vec<u32> {
    std::fs::read_dir("/proc")
        .map(|d| {
            d.flatten()
                .filter_map(|e| e.file_name().to_str().and_then(|n| n.parse().ok()))
                .collect()
        })
        .unwrap_or_default()
}

fn exe_matches(pid: u32, exe: &str) -> bool {
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .map(|p| crate::apps::exe_matches_path(exe, &p.to_string_lossy()))
        .unwrap_or(false)
}

/// A process of this user that is an app's main process: Electron's and Chromium's helpers
/// (renderer, GPU...) carry `--type=`, the main process does not. Another user's processes are
/// never ours to report or to signal.
fn is_main_process_of_mine(pid: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions.
    let me = unsafe { libc::geteuid() };
    let Ok(meta) = std::fs::metadata(format!("/proc/{pid}")) else {
        return false;
    };
    if meta.uid() != me {
        return false;
    }
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .is_ok_and(|c| !c.windows(7).any(|w| w == b"--type="))
}

fn has_env(pid: u32, entry: &[u8]) -> bool {
    std::fs::read(format!("/proc/{pid}/environ"))
        .is_ok_and(|env| env.split(|&b| b == 0).any(|kv| kv == entry))
}

/// zalo-cli's background Zalo (no window) runs with ZALO_SERVER=1.
fn is_zalo_server(pid: u32) -> bool {
    has_env(pid, b"ZALO_SERVER=1")
}

fn in_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|d| d.join(program).is_file()))
}

/// Runs a short helper command without leaving a zombie behind.
fn spawn_and_reap(mut cmd: Command) -> bool {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match cmd.spawn() {
        Ok(mut child) => {
            let _ = std::thread::Builder::new()
                .name("reap".into())
                .spawn(move || child.wait());
            true
        }
        Err(_) => false,
    }
}

fn wayland_display(pid: u32) -> Option<String> {
    let env = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    env.split(|&b| b == 0)
        .find_map(|kv| kv.strip_prefix(b"WAYLAND_DISPLAY="))
        .map(|v| String::from_utf8_lossy(v).into_owned())
}

pub fn parent_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::{Env, apps};

    /// A fake home with a "Slack" that is a copy of sleep(1).
    fn fake_slack() -> (std::path::PathBuf, String, Env) {
        let home = crate::testutil::tempdir("supervisor");
        let dir = home.join(".local/share/slack-desktop");
        std::fs::create_dir_all(&dir).unwrap();
        let slack = dir.join("slack");
        std::fs::copy("/usr/bin/sleep", &slack).unwrap();
        // A child another test forked during the copy holds it open for writing until its exec,
        // and running it fails with "text file busy" until then; once it runs, it always will.
        let runs = (0..200).any(|_| match Command::new(&slack).arg("0").status() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(10));
                false
            }
            r => {
                r.unwrap();
                true
            }
        });
        assert!(runs, "the copied sleep is still busy after 2 s");
        let mut env = Env::new();
        env.insert("HOME".into(), home.to_string_lossy().into());
        (
            home,
            std::fs::canonicalize(&slack)
                .unwrap()
                .to_string_lossy()
                .into(),
            env,
        )
    }

    fn wait_until(mut f: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(6);
        while Instant::now() < end {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn hands_over_from_a_copy_outside() {
        // A "Slack" runs outside Chathub. Chathub does not start a second one, and taking over
        // closes the outside copy and starts Chathub's own.
        let (home, slack, env) = fake_slack();
        let mut sup = Supervisor::new(apps(&env), format!("chathub-test-{}", std::process::id()));
        assert_eq!(
            sup.app("slack").unwrap().program.as_str(),
            home.join(".local/share/slack-desktop/slack")
                .to_str()
                .unwrap()
        );
        let mut outside = Command::new(&slack)
            .arg("60")
            .env_remove("WAYLAND_DISPLAY")
            .spawn()
            .unwrap();
        assert!(wait_until(|| !sup.outside_pids("slack").is_empty()));

        sup.start("slack");
        assert_eq!(sup.state("slack"), State::Elsewhere);
        assert_eq!(sup.message("slack"), "Slack is open outside Chathub.");

        sup.take_over("slack");
        assert!(wait_until(|| outside.try_wait().unwrap().is_some()));
        // Then Chathub starts its own (sleep rejects Slack's flags and quits).
        assert!(wait_until(|| {
            sup.tick();
            !matches!(sup.state("slack"), State::Elsewhere | State::Stopped)
        }));
        sup.stop_all();
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn moves_here_when_the_copy_outside_quits() {
        // The pane says the app moves here by itself once the copy outside quits.
        let (home, slack, env) = fake_slack();
        let mut sup = Supervisor::new(
            apps(&env),
            format!("chathub-test-moves-{}", std::process::id()),
        );
        let mut outside = Command::new(&slack)
            .arg("60")
            .env_remove("WAYLAND_DISPLAY")
            .spawn()
            .unwrap();
        assert!(wait_until(|| !sup.outside_pids("slack").is_empty()));
        sup.start("slack");
        assert_eq!(sup.state("slack"), State::Elsewhere);
        for _ in 0..5 {
            assert!(!sup.tick());
        }
        assert_eq!(sup.state("slack"), State::Elsewhere);

        outside.kill().unwrap();
        outside.wait().unwrap();
        // Stopped here and reported, so the compositor starts it if the user wants it on.
        let mut freed = false;
        assert!(wait_until(|| {
            freed |= sup.tick();
            sup.state("slack") == State::Stopped
        }));
        assert!(freed);
        assert!(!sup.tick());
        sup.stop_all();
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn stays_elsewhere_when_only_the_app_said_so() {
        // An app that exits saying it runs elsewhere (Zalo's launcher, about zalo-cli's
        // server) with no copy found outside is not started again and again.
        let (home, _slack, env) = fake_slack();
        let mut sup = Supervisor::new(
            apps(&env),
            format!("chathub-test-said-{}", std::process::id()),
        );
        sup.set(
            "slack",
            State::Elsewhere,
            "Zalo is running in the background for zalo-cli.",
        );
        for _ in 0..3 {
            assert!(!sup.tick());
            std::thread::sleep(ELSEWHERE_CHECK / 2);
        }
        assert_eq!(sup.state("slack"), State::Elsewhere);
        sup.stop_all();
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn knows_its_display_under_the_snap_name() {
        // A snap app has WAYLAND_DISPLAY=wayland-0-<socket>, or a full path to it once the
        // Slack snap's launcher has rewritten it: either way the copy is Chathub's.
        let mut sup = Supervisor::new(Vec::new(), "chathub-rune-me");
        let snap = "/run/user/1000/wayland-0-chathub-rune-me";
        assert!(!sup.is_our_display(Some(snap)));
        sup.set_snap_socket("wayland-0-chathub-rune-me".into());
        assert!(sup.is_our_display(Some("chathub-rune-me")));
        assert!(sup.is_our_display(Some("wayland-0-chathub-rune-me")));
        assert!(sup.is_our_display(Some(snap)));
        assert!(!sup.is_our_display(Some("wayland-1")));
        assert!(!sup.is_our_display(Some("/run/user/1000/xwayland-0-chathub-rune-me")));
        assert!(!sup.is_our_display(None));
    }

    #[test]
    fn keeps_a_copy_that_started_itself_again() {
        // Telegram starts itself again after an update. That copy is not Chathub's child, but it
        // uses Chathub's display, so it is Chathub's.
        let (home, slack, env) = fake_slack();
        let socket = format!("chathub-test-own-{}", std::process::id());
        let mut sup = Supervisor::new(apps(&env), socket.clone());
        let mut copy = Command::new(&slack)
            .arg("60")
            .env("WAYLAND_DISPLAY", &socket)
            .spawn()
            .unwrap();
        let pid = copy.id();
        assert!(wait_until(|| exe_matches(pid, &slack)));
        assert_eq!(sup.service_for_pid(pid).as_deref(), Some("slack"));

        sup.start("slack"); // keeps that copy instead of starting another
        assert_eq!(sup.state("slack"), State::Running);
        assert!(sup.child_pids().is_empty());
        sup.stop("slack");
        assert!(wait_until(|| copy.try_wait().unwrap().is_some()));
        assert!(wait_until(|| {
            sup.tick();
            sup.state("slack") == State::Stopped
        }));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn restarts_a_crash_and_gives_up_on_quick_exits() {
        let mut env = Env::new();
        env.insert("HOME".into(), "/nonexistent".into());
        env.insert(
            "CHATHUB_APP_TELEGRAM".into(),
            "sh -c \"echo boom; exit 3\"".into(),
        );
        let mut sup = Supervisor::new(apps(&env), "chathub-test-crash");
        sup.start("telegram");
        assert_eq!(sup.state("telegram"), State::Starting);
        assert!(wait_until(|| {
            sup.tick();
            sup.state("telegram") == State::Crashed
        }));
        assert!(
            sup.message("telegram").contains("starting it again"),
            "{}",
            sup.message("telegram")
        );
        // Two more quick exits and it stops trying, showing what the app printed.
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end && !sup.message("telegram").contains("keeps quitting") {
            sup.tick();
            std::thread::sleep(Duration::from_millis(50));
        }
        let msg = sup.message("telegram");
        assert!(
            msg.contains("keeps quitting (exit 3)") && msg.contains("boom"),
            "{msg}"
        );
        sup.tick();
        assert_eq!(sup.state("telegram"), State::Crashed);
    }

    #[test]
    fn stops_on_request_and_reports_missing_apps() {
        let mut env = Env::new();
        env.insert("HOME".into(), "/nonexistent".into());
        env.insert("CHATHUB_APP_SLACK".into(), "sleep 60".into());
        let mut sup = Supervisor::new(apps(&env), "chathub-test-stop");
        sup.start("slack");
        let pid = *sup.child_pids().keys().next().unwrap();
        assert_eq!(sup.service_for_pid(pid).as_deref(), Some("slack"));
        sup.hold("slack");
        assert!(wait_until(|| {
            sup.tick();
            sup.state("slack") == State::Stopped
        }));
        assert!(sup.held("slack"));
        if !std::path::Path::new("/usr/bin/zalo").exists() {
            assert_eq!(sup.state("zalo"), State::Missing);
            assert!(sup.message("zalo").contains("not installed"));
        }
    }
}
