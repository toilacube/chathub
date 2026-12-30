//! Files dragged from the desktop (a file manager) onto an app or a web page in Chathub.
//!
//! The desktop's drag ends at Chathub's window: Rune hears it there (`ui::content`). The
//! compositor then starts a drag of its own with the same files (`comp::Hub::file_drag`), which
//! the app under the pointer gets as it would from the desktop.
//!
//! An app says whether it takes the files a moment after the drag reaches it (Chromium reads
//! them first, then asks its page). A drop made before that waits for the answer, else a quick
//! drag and drop would be lost.

use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const MIME: &str = "text/uri-list";

/// What the UI hears of the desktop's drag, in points from the content area's top-left.
#[derive(Debug)]
pub enum Event {
    Enter { paths: Vec<PathBuf>, x: f64, y: f64 },
    Move { x: f64, y: f64 },
    Leave,
    Drop { paths: Vec<PathBuf>, x: f64, y: f64 },
}

/// Rune says a drag left just before it says the files were dropped: only a drag that stays
/// away this long has left.
const LEAVE_GRACE: Duration = Duration::from_millis(50);
/// Chromium first says it takes any files, then what its page says: a drop sooner than this
/// after the drag came in waits for the page.
const SETTLE: Duration = Duration::from_millis(300);
/// How long after the drag came in an app may take to say it wants the files.
const ANSWER: Duration = Duration::from_millis(1000);
/// A drop later than that still waits this long: the app may be answering for a new place.
const LAST_ANSWER: Duration = Duration::from_millis(200);

/// What to do with the drag now.
#[derive(Debug, PartialEq)]
pub enum Step {
    Wait,
    /// Let go of the files over the app.
    Release,
    /// Take the drag away.
    Cancel,
}

/// The compositor's drag, while the desktop's is over the content area.
pub struct Drag {
    since: Instant,
    /// The app under the pointer takes the files.
    pub taken: bool,
    left: Option<Instant>,
    release_by: Option<Instant>,
}

impl Drag {
    pub fn new(now: Instant) -> Drag {
        Drag {
            since: now,
            taken: false,
            left: None,
            release_by: None,
        }
    }

    pub fn leave(&mut self, now: Instant) {
        if self.release_by.is_none() {
            self.left = Some(now);
        }
    }

    pub fn drop(&mut self, now: Instant) {
        self.left = None;
        self.release_by = Some((self.since + ANSWER).max(now + LAST_ANSWER));
    }

    /// The files were dropped: the pointer no longer moves the drag.
    pub fn dropped(&self) -> bool {
        self.release_by.is_some()
    }

    pub fn step(&self, now: Instant) -> Step {
        match (self.release_by, self.left) {
            // Late and not taken: the release tells the app the drag is over, without a drop.
            (Some(by), _) if now >= by || (self.taken && now >= self.since + SETTLE) => {
                Step::Release
            }
            (None, Some(left)) if now >= left + LEAVE_GRACE => Step::Cancel,
            _ => Step::Wait,
        }
    }
}

/// The files as `text/uri-list` (RFC 2483).
pub fn uri_list(paths: &[PathBuf]) -> Vec<u8> {
    paths
        .iter()
        .map(|p| file_uri(p) + "\r\n")
        .collect::<String>()
        .into_bytes()
}

fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// Writes the list into the app's pipe, on a thread: an app that does not read must not stop
/// the compositor.
pub fn send(list: Vec<u8>, fd: OwnedFd) {
    let _ = std::thread::Builder::new()
        .name("file-drag".into())
        .spawn(move || {
            let _ = std::fs::File::from(fd).write_all(&list);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn writes_uris_apps_can_read() {
        let list = uri_list(&["/tmp/a.png".into(), "/home/an/Ảnh #1 100%.png".into()]);
        assert_eq!(
            String::from_utf8(list).unwrap(),
            "file:///tmp/a.png\r\nfile:///home/an/%E1%BA%A2nh%20%231%20100%25.png\r\n"
        );
    }

    #[test]
    fn a_drop_waits_for_the_app_to_take_it() {
        let t = Instant::now();
        let mut d = Drag::new(t);
        d.drop(t + 10 * MS);
        assert_eq!(d.step(t + 500 * MS), Step::Wait);
        d.taken = true;
        assert_eq!(d.step(t + 200 * MS), Step::Wait); // Chromium's word, not yet its page's
        assert_eq!(d.step(t + 500 * MS), Step::Release);
    }

    #[test]
    fn a_drop_nobody_takes_ends() {
        let t = Instant::now();
        let mut d = Drag::new(t);
        d.drop(t + 5000 * MS);
        assert_eq!(d.step(t + 5100 * MS), Step::Wait);
        assert_eq!(d.step(t + 5200 * MS), Step::Release);
    }

    #[test]
    fn the_leave_before_a_drop_does_not_cancel_it() {
        let t = Instant::now();
        let mut d = Drag::new(t);
        d.taken = true;
        d.leave(t + 300 * MS);
        assert_eq!(d.step(t + 310 * MS), Step::Wait);
        d.drop(t + 311 * MS);
        assert_eq!(d.step(t + 400 * MS), Step::Release);
    }

    #[test]
    fn a_drag_that_leaves_is_cancelled() {
        let t = Instant::now();
        let mut d = Drag::new(t);
        d.taken = true;
        d.leave(t);
        assert_eq!(d.step(t + 50 * MS), Step::Cancel);
    }
}
