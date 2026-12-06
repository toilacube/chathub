//! The desktop's clipboard for the apps and theirs for the desktop, as the Qt app bridges them:
//! wl-clipboard on the desktop's display (`wl-paste --watch` hears every copy there, through the
//! data-control protocol, so Chathub's window needs no focus for it).
//!
//! - A copy on the desktop becomes the compositor's selection (its MIME types only); an app that
//!   pastes gets the bytes straight from `wl-paste --type` into its pipe.
//! - A copy in an app goes to the desktop with `wl-copy`: its image if it has one, else its text.
//!   That copy comes back through `--watch` too; it is not taken from the app again.
//!
//! `CHATHUB_WL_PASTE` / `CHATHUB_WL_COPY` replace the two commands (the UI tests use a fake
//! desktop clipboard in a file); `CHATHUB_CLIPBOARD=off` turns the bridge off.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::OwnedFd;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use smithay::reexports::calloop::channel::Sender;

/// What the bridge's threads report to the compositor thread.
#[derive(Debug)]
pub enum Event {
    /// The desktop's clipboard changed (or the watch started): its MIME types now.
    Desktop(Vec<String>),
    /// `wl-paste --watch` ended; it is started again later.
    WatchEnded,
}

/// The largest copy taken from an app for the desktop.
const MAX_COPY: u64 = 64 << 20;
/// How long a copy of ours on the desktop is recognised when it comes back through --watch.
const ECHO: Duration = Duration::from_millis(1500);

pub struct Bridge {
    paste: Vec<String>,
    copy: Vec<String>,
    events: Sender<Event>,
    watch: Option<Child>,
    retry_at: Option<Instant>,
    retry_after: Duration,
    /// When an app's copy last went to the desktop (set again when wl-copy starts).
    pushed_at: Arc<Mutex<Option<Instant>>>,
}

impl Bridge {
    /// None when turned off or without a desktop display to bridge with.
    pub fn new(events: Sender<Event>) -> Option<Bridge> {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        if env("CHATHUB_CLIPBOARD").as_deref() == Some("off") {
            return None;
        }
        let paste = env("CHATHUB_WL_PASTE");
        let copy = env("CHATHUB_WL_COPY");
        if paste.is_none() && env("WAYLAND_DISPLAY").is_none() {
            eprintln!("[clipboard] no desktop display: the apps' clipboard stays their own");
            return None;
        }
        let mut b = Bridge {
            paste: crate::apps::split_command(&paste.unwrap_or_else(|| "wl-paste".into())),
            copy: crate::apps::split_command(&copy.unwrap_or_else(|| "wl-copy".into())),
            events,
            watch: None,
            retry_at: None,
            retry_after: Duration::from_secs(1),
            pushed_at: Arc::default(),
        };
        b.start_watch();
        Some(b)
    }

    fn command(argv: &[String], args: &[&str]) -> Command {
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        cmd
    }

    fn start_watch(&mut self) {
        let mut cmd = Self::command(&self.paste, &["--watch", "echo", "changed"]);
        cmd.stdout(Stdio::piped());
        crate::supervisor::die_with_parent(&mut cmd);
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("[clipboard] {}: {e}", self.paste[0]);
                self.watch_ended();
                return;
            }
        };
        let out = child.stdout.take().unwrap();
        let (paste, events) = (self.paste.clone(), self.events.clone());
        let spawned = std::thread::Builder::new()
            .name("clipboard-watch".into())
            .spawn(move || {
                for line in BufReader::new(out).lines() {
                    if line.is_err() {
                        break;
                    }
                    let _ = events.send(Event::Desktop(list_types(&paste)));
                }
                let _ = events.send(Event::WatchEnded);
            });
        if spawned.is_err() {
            let _ = child.kill();
            let _ = child.wait();
            self.watch_ended();
            return;
        }
        self.watch = Some(child);
    }

    /// The watch is started again after 1 s, doubling up to a minute while it keeps ending.
    pub fn watch_ended(&mut self) {
        if let Some(mut c) = self.watch.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.retry_at = Some(Instant::now() + self.retry_after);
        self.retry_after = (self.retry_after * 2).min(Duration::from_secs(60));
    }

    pub fn tick(&mut self) {
        if self.retry_at.is_some_and(|at| Instant::now() >= at) {
            self.retry_at = None;
            self.start_watch();
        }
    }

    /// Whether a change on the desktop is the app's copy we just put there.
    pub fn is_echo(&mut self) -> bool {
        self.retry_after = Duration::from_secs(1);
        self.pushed_at
            .lock()
            .unwrap()
            .is_some_and(|at| at.elapsed() < ECHO)
    }

    /// An app pastes the desktop's clipboard: `wl-paste` writes it into the app's pipe.
    pub fn paste_into(&self, mime: &str, fd: OwnedFd) {
        let mut cmd = Self::command(&self.paste, &["--no-newline", "--type", mime]);
        cmd.stdout(Stdio::from(fd));
        match cmd.spawn() {
            Ok(child) => reap_within(child, Duration::from_secs(10)),
            Err(e) => eprintln!("[clipboard] {}: {e}", self.paste[0]),
        }
    }

    /// An app copied: its data (read from `pipe`, which the app writes and closes) goes to the
    /// desktop with `wl-copy --type`.
    pub fn copy_from(&mut self, mime: String, pipe: std::io::PipeReader) {
        let (copy, pushed_at) = (self.copy.clone(), self.pushed_at.clone());
        let _ = std::thread::Builder::new()
            .name("clipboard-copy".into())
            .spawn(move || {
                let mut data = Vec::new();
                if pipe.take(MAX_COPY + 1).read_to_end(&mut data).is_err() || data.is_empty() {
                    return;
                }
                // Cut short, an image would arrive broken: the desktop keeps what it had.
                if data.len() as u64 > MAX_COPY {
                    eprintln!(
                        "[clipboard] app copy over {} MiB: not sent to the desktop",
                        MAX_COPY >> 20
                    );
                    return;
                }
                let mut cmd = Self::command(&copy, &["--type", &mime]);
                cmd.stdin(Stdio::piped()).stdout(Stdio::null());
                *pushed_at.lock().unwrap() = Some(Instant::now());
                // wl-copy stays behind to serve the copy after Chathub quits; not a child to kill.
                match cmd.spawn() {
                    Ok(mut child) => {
                        if let Some(mut stdin) = child.stdin.take() {
                            let _ = stdin.write_all(&data);
                        }
                        reap_within(child, Duration::from_secs(10));
                    }
                    Err(e) => eprintln!("[clipboard] {}: {e}", copy[0]),
                }
            });
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        if let Some(mut c) = self.watch.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// The desktop clipboard's MIME types (`wl-paste --list-types`); none when it is empty.
fn list_types(paste: &[String]) -> Vec<String> {
    let mut cmd = Bridge::command(paste, &["--list-types"]);
    cmd.stdout(Stdio::piped());
    let Ok(mut child) = cmd.spawn() else {
        return Vec::new();
    };
    let mut out = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = (&mut stdout).take(1 << 16).read_to_string(&mut out);
    }
    reap_within(child, Duration::from_secs(3));
    out.lines()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

/// Waits for a helper on a thread, killing it if it outlives `limit` (a client that never reads
/// its pipe must not keep a wl-paste around).
pub fn reap_within(mut child: Child, limit: Duration) {
    let _ = std::thread::Builder::new()
        .name("clipboard-reap".into())
        .spawn(move || {
            let end = Instant::now() + limit;
            while Instant::now() < end {
                if !matches!(child.try_wait(), Ok(None)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = child.kill();
            let _ = child.wait();
        });
}

/// What an app's copy goes to the desktop as: its image, else its text, else its first type.
pub fn pick(mimes: &[String]) -> Option<String> {
    let has = |m: &str| mimes.iter().any(|x| x == m);
    [
        "image/png",
        "text/plain;charset=utf-8",
        "UTF8_STRING",
        "text/plain",
    ]
    .into_iter()
    .find(|m| has(m))
    .map(str::to_string)
    .or_else(|| mimes.iter().find(|m| m.starts_with("image/")).cloned())
    .or_else(|| mimes.first().cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn picks_image_then_text() {
        assert_eq!(
            pick(&v(&["text/html", "text/plain", "image/png"])).as_deref(),
            Some("image/png")
        );
        assert_eq!(
            pick(&v(&["text/html", "text/plain;charset=utf-8", "text/plain"])).as_deref(),
            Some("text/plain;charset=utf-8")
        );
        assert_eq!(
            pick(&v(&["UTF8_STRING", "TEXT"])).as_deref(),
            Some("UTF8_STRING")
        );
        assert_eq!(
            pick(&v(&["text/html", "image/jpeg"])).as_deref(),
            Some("image/jpeg")
        );
        assert_eq!(
            pick(&v(&["application/x-thing"])).as_deref(),
            Some("application/x-thing")
        );
        assert_eq!(pick(&[]), None);
    }
}
