//! The desktop apps' dock badges: the launcher API's `Update` signal on the session bus
//! (`com.canonical.Unity.LauncherEntry`), which docks read an app's unread count from.
//!
//! Zalo's window title is always "Zalo", so its count can only come from here: Zalo hands it to
//! Electron's `app.setBadgeCount`, which sends nothing outside Unity, and zalo-linux sends this
//! signal for it instead. It is heard on the desktop's own bus, not only through Chathub's proxy
//! (busproxy.rs), so the count shows also while Zalo is open outside Chathub.

use std::io;
use std::time::Duration;

use crate::dbus::{self, Conn, Message, SIGNAL};

pub const INTERFACE: &str = "com.canonical.Unity.LauncherEntry";

/// What one `Update` changes, as docks read it.
#[derive(Clone, Debug, PartialEq)]
pub struct Badge {
    /// The app it is for: "application://zalo-linux.desktop".
    pub app: String,
    pub count: Option<i64>,
    /// Whether the count shows; false hides it, whatever the count.
    pub visible: Option<bool>,
}

/// An `Update` (app uri, {property: value}): its count and whether it shows. None for other
/// messages, malformed ones, and ones that change neither.
pub fn badge(m: &Message) -> Option<Badge> {
    let h = &m.header;
    if h.kind != SIGNAL || !h.is(INTERFACE, "Update") || h.signature != "sa{sv}" {
        return None;
    }
    let mut r = m.body();
    let app = r.string().ok()?.to_string();
    let len = r.u32().ok()? as usize;
    r.align(8).ok()?;
    let end = r.pos().checked_add(len)?;
    let (mut count, mut visible) = (None, None);
    while r.pos() < end {
        r.align(8).ok()?;
        let key = r.string().ok()?;
        let sig = r.signature().ok()?;
        match (key, sig) {
            ("count", "x") => count = Some(r.u64().ok()? as i64),
            ("count", "t") => count = Some(r.u64().ok()?.min(i64::MAX as u64) as i64),
            ("count", "i") => count = Some(r.u32().ok()? as i32 as i64),
            ("count", "u") => count = Some(r.u32().ok()? as i64),
            ("count-visible", "b") => visible = Some(r.u32().ok()? != 0),
            _ => {
                if dbus::types(sig).ok()?.len() != 1 {
                    return None;
                }
                r.skip(sig).ok()?;
            }
        }
    }
    (count.is_some() || visible.is_some()).then_some(Badge {
        app,
        count,
        visible,
    })
}

/// Hears every app's badge on the bus at `address`, on a thread of its own, until the bus goes.
pub fn watch(address: &str, heard: impl Fn(Badge) + Send + 'static) -> io::Result<()> {
    let mut conn = Conn::open(address, Duration::from_secs(2))?;
    conn.add_match(&format!(
        "type='signal',interface='{INTERFACE}',member='Update'"
    ))?;
    std::thread::Builder::new()
        .name("launcher".into())
        .spawn(move || {
            loop {
                match conn.next() {
                    Ok(Some(m)) => {
                        if let Some(b) = badge(&m) {
                            heard(b);
                        }
                    }
                    Ok(None) => return eprintln!("[launcher] the session bus has gone"),
                    Err(e) => return eprintln!("[launcher] session bus: {e}"),
                }
            }
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::busproxy::{Proxy, tests::private_bus};
    use std::process::Command;
    use std::sync::{Mutex, mpsc};

    const WAIT: Duration = Duration::from_secs(5);

    /// Sends an `Update` as zalo-linux does, with gdbus; false without gdbus.
    fn emit(address: &str, props: &str) -> bool {
        // --session, as zalo-linux: with --address gdbus skips the bus's Hello, and the bus drops
        // what it sends.
        let out = Command::new("gdbus")
            .env("DBUS_SESSION_BUS_ADDRESS", address)
            .args([
                "emit",
                "--session",
                "--object-path",
                "/com/canonical/unity/launcherentry/zalo_linux",
                "--signal",
                &format!("{INTERFACE}.Update"),
                "application://zalo-linux.desktop",
                props,
            ])
            .output();
        match out {
            Ok(o) => {
                assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
                true
            }
            Err(_) => false,
        }
    }

    #[test]
    fn hears_the_apps_badges_inside_chathub_and_out() {
        let dir = crate::testutil::tempdir("launcher");
        let Some(bus) = private_bus(&dir) else {
            eprintln!("SKIP: no dbus-daemon");
            return;
        };
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        watch(&bus.address, move |b| {
            let _ = tx.lock().unwrap().send(b);
        })
        .unwrap();
        // The match goes without an answer: give the bus a moment to take it.
        std::thread::sleep(Duration::from_millis(200));

        // Zalo open outside Chathub: straight on the desktop's bus.
        if !emit(
            &bus.address,
            "{'count': <int64 23>, 'count-visible': <true>}",
        ) {
            eprintln!("SKIP: no gdbus");
            return;
        }
        let b = rx.recv_timeout(WAIT).unwrap();
        assert_eq!(
            b,
            Badge {
                app: "application://zalo-linux.desktop".into(),
                count: Some(23),
                visible: Some(true),
            }
        );
        // Zalo in Chathub: through Chathub's proxy, which passes it on.
        let proxy = Proxy::start(&dir.join("proxy"), bus.address.clone()).unwrap();
        emit(
            &proxy.address(),
            "{'progress': <0.5>, 'urgent': <false>, 'count': <int64 7>}",
        );
        let b = rx.recv_timeout(WAIT).unwrap();
        assert_eq!((b.count, b.visible), (Some(7), None));
        emit(&bus.address, "{'count-visible': <false>}");
        let b = rx.recv_timeout(WAIT).unwrap();
        assert_eq!((b.count, b.visible), (None, Some(false)));
        // Neither count nor visibility: nothing to tell.
        emit(&bus.address, "{'urgent': <true>}");
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    }
}
