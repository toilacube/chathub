//! The session bus as the hosted apps see it: a socket of Chathub's own that passes everything
//! through to the real session bus, except the desktop's light or dark while Chathub's choice
//! differs from it.
//!
//! Telegram, Slack and Zalo (and Chromium, for the web chats' browser parts) read
//! `org.freedesktop.appearance` `color-scheme` from xdg-desktop-portal and listen for its
//! `SettingChanged`. That setting is the whole desktop's, so it cannot be changed for Chathub
//! alone. Instead each app connects here (`DBUS_SESSION_BUS_ADDRESS`), and every connection gets
//! a connection of its own to the real bus: names, signals, file descriptors and notifications
//! all work as before. While the user forces light or dark, the proxy puts that setting into the
//! portal's answers to Read, ReadOne and ReadAll, drops the portal's own changes of it, and tells
//! the apps when the choice changes, as the portal would. Following the desktop, it changes
//! nothing.
//!
//! Only the thread reading the bus writes the bus's messages and the answers to the app, in the
//! bus's order (an answer never overtakes the reply to the app's Hello); announcements of a new
//! choice come from one thread, in the order the choices were made.
//!
//! The proxy also hears the desktop notifications the apps send (`Notify` calls, which go on to
//! the desktop untouched) and hands them to the inbox (`on_notify`, inbox/dbus.rs).

use std::collections::HashMap;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak, mpsc};
use std::time::Duration;

use crate::appearance::{self, GNOME_NAMESPACE, KEY, NAMESPACE, PORTAL, PORTAL_PATH, SETTINGS};
use crate::dbus::{
    self, ERROR, METHOD_CALL, METHOD_RETURN, Message, NO_REPLY_EXPECTED, Out, Reader, SIGNAL,
    Value, Wr,
};

/// An app that stops reading for this long is cut off, as the real bus would, rather than hold
/// up the others.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// A connection that has not finished the handshake by then is dropped.
const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";

/// A desktop notification an app sent through the proxy.
#[derive(Clone, Debug, PartialEq)]
pub struct Notification {
    /// The process on the other end of the app's connection.
    pub pid: Option<u32>,
    /// The connection's own count, with `pid` unique while the app runs.
    pub serial: u32,
    /// The notification it updates (the desktop's id for it), or 0 for a new one.
    pub replaces: u32,
    pub app: String,
    pub summary: String,
    pub body: String,
}

pub type OnNotify = Arc<dyn Fn(Notification) + Send + Sync>;

pub struct Proxy {
    shared: Arc<Shared>,
    path: PathBuf,
    /// The announcer: what the apps now see, the portal's name, and who listens.
    announce: mpsc::Sender<(u32, String, Vec<Arc<Client>>)>,
}

struct Shared {
    upstream: String,
    state: Mutex<State>,
    debug: bool,
    notify: Mutex<Option<OnNotify>>,
}

struct State {
    /// The scheme the apps get instead of the desktop's.
    forced: Option<u32>,
    desktop: u32,
    /// The portal's unique name, which its signals come from (and ours must too: libraries
    /// check a signal's sender against the name's owner).
    portal: Option<String>,
    clients: Vec<Weak<Client>>,
}

/// A call to the portal's Settings whose answer gets the forced scheme, if one is forced when it
/// comes.
enum Asked {
    All,
    /// Read (the value in one more variant) or ReadOne of a scheme setting.
    One {
        read: bool,
        namespace: String,
    },
}

struct Client {
    /// The app's end. Everything for the app is written here, under this lock.
    out: Mutex<UnixStream>,
    pid: Option<u32>,
    /// The app reads or listens for the portal's settings, so it hears when the choice changes.
    listens: AtomicBool,
    serial: AtomicU32,
    /// The app's calls to the portal's Settings, by serial, until their answers come.
    asked: Mutex<HashMap<u32, Asked>>,
}

impl Client {
    fn out(&self) -> MutexGuard<'_, UnixStream> {
        self.out.lock().unwrap()
    }

    fn next_serial(&self) -> u32 {
        self.serial.fetch_add(1, Ordering::Relaxed) + 1
    }
}

fn send(out: &UnixStream, bytes: &[u8], fds: &[OwnedFd]) -> io::Result<()> {
    dbus::send(out.as_raw_fd(), bytes, fds)
}

/// What the app gets for a setting while `scheme` is forced; None for settings left alone.
fn forced_value(namespace: &str, key: &str, scheme: u32) -> Option<Value> {
    match (namespace, key) {
        (NAMESPACE, KEY) => Some(Value::U32(scheme)),
        (GNOME_NAMESPACE, KEY) => Some(Value::Str(appearance::gnome_value(scheme).into())),
        _ => None,
    }
}

/// An address for a socket path, escaped as D-Bus addresses are.
fn address_of(path: &Path) -> String {
    let mut out = String::from("unix:path=");
    for b in path.as_os_str().as_encoded_bytes() {
        if b.is_ascii_alphanumeric() || b"-_/.\\*".contains(b) {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{b:02x}"));
        }
    }
    out
}

fn peer_uid(s: &UnixStream) -> Option<u32> {
    peer_cred(s).map(|c| c.uid)
}

fn peer_cred(s: &UnixStream) -> Option<libc::ucred> {
    // SAFETY: getsockopt fills at most `len` bytes of a ucred.
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    let r = unsafe {
        libc::getsockopt(
            s.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    (r == 0).then_some(cred)
}

impl Proxy {
    /// Listens at `path` and passes each app through to the bus at `upstream`.
    pub fn start(path: &Path, upstream: String) -> io::Result<Proxy> {
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        let shared = Arc::new(Shared {
            upstream,
            state: Mutex::new(State {
                forced: None,
                desktop: appearance::DARK,
                portal: None,
                clients: Vec::new(),
            }),
            debug: std::env::var_os("CHATHUB_DEBUG").is_some(),
            notify: Mutex::new(None),
        });
        let (announce, todo) = mpsc::channel();
        std::thread::Builder::new()
            .name("bus-announce".into())
            .spawn(move || announcer(todo))?;
        let sh = shared.clone();
        std::thread::Builder::new()
            .name("bus-proxy".into())
            .spawn(move || {
                let me = unsafe { libc::getuid() };
                for app in listener.incoming() {
                    let Ok(app) = app else {
                        // Out of file descriptors, say: try again in a moment, not in a spin.
                        std::thread::sleep(Duration::from_millis(100));
                        continue;
                    };
                    if peer_uid(&app) != Some(me) {
                        continue;
                    }
                    let sh = sh.clone();
                    let _ = std::thread::Builder::new()
                        .name("bus-app".into())
                        .spawn(move || {
                            if let Err(e) = serve(&sh, app) {
                                if sh.debug {
                                    eprintln!("[bus] connection ended: {e}");
                                }
                            }
                        });
                }
            })?;
        Ok(Proxy {
            shared,
            path: path.to_path_buf(),
            announce,
        })
    }

    /// What the apps put in `DBUS_SESSION_BUS_ADDRESS`.
    pub fn address(&self) -> String {
        address_of(&self.path)
    }

    /// Who hears the apps' desktop notifications (None: no one). Called on the thread reading
    /// that app, so it must not block.
    pub fn on_notify(&self, f: Option<OnNotify>) {
        *self.shared.notify.lock().unwrap() = f;
    }

    /// The desktop's scheme and the portal's name, as the desktop watcher hears them. While the
    /// apps follow the desktop they hear its changes from the portal itself.
    pub fn set_desktop(&self, scheme: u32, portal: Option<String>) {
        let mut st = self.shared.state.lock().unwrap();
        st.desktop = scheme;
        if portal.is_some() {
            st.portal = portal;
        }
    }

    /// Forces a scheme on the apps (None: the desktop's), and tells them if what they see
    /// changes.
    pub fn set_forced(&self, forced: Option<u32>) {
        let mut st = self.shared.state.lock().unwrap();
        let before = st.forced.unwrap_or(st.desktop);
        st.forced = forced;
        let after = forced.unwrap_or(st.desktop);
        if before == after {
            return;
        }
        let Some(portal) = st.portal.clone() else {
            return;
        };
        st.clients.retain(|c| c.strong_count() > 0);
        let clients: Vec<Arc<Client>> = st
            .clients
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|c| c.listens.load(Ordering::Relaxed))
            .collect();
        if self.shared.debug {
            eprintln!(
                "[bus] color-scheme {after} to {} app connections",
                clients.len()
            );
        }
        // Queued while the state is still locked, so announcements keep the choices' order; sent
        // by the announcer, so an app that is not reading never holds up the window.
        let _ = self.announce.send((after, portal, clients));
    }
}

/// Tells each listening app the scheme it now sees, as the portal's SettingChanged (both
/// namespaces), one choice after another.
fn announcer(todo: mpsc::Receiver<(u32, String, Vec<Arc<Client>>)>) {
    for (scheme, portal, clients) in todo {
        for c in clients {
            let out = c.out();
            for ns in [NAMESPACE, GNOME_NAMESPACE] {
                let value = forced_value(ns, KEY, scheme).expect("a scheme key");
                let mut body = Wr::default();
                body.string(ns);
                body.string(KEY);
                body.variant(&value);
                let msg = dbus::build(
                    &Out {
                        kind: SIGNAL,
                        serial: c.next_serial(),
                        path: Some(PORTAL_PATH),
                        interface: Some(SETTINGS),
                        member: Some("SettingChanged"),
                        sender: Some(&portal),
                        signature: "ssv",
                        ..Out::default()
                    },
                    &body.b,
                );
                if send(&out, &msg, &[]).is_err() {
                    break;
                }
            }
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn serve(sh: &Arc<Shared>, mut app: UnixStream) -> io::Result<()> {
    let mut bus = dbus::connect(&sh.upstream)?;
    bus.set_read_timeout(Some(AUTH_TIMEOUT))?;
    let guid = dbus::client_auth(&mut bus)?;
    bus.set_read_timeout(None)?;
    app.set_read_timeout(Some(AUTH_TIMEOUT))?;
    dbus::server_auth(&mut app, &guid)?;
    app.set_read_timeout(None)?;
    app.set_write_timeout(Some(SEND_TIMEOUT))?;
    let client = Arc::new(Client {
        out: Mutex::new(app.try_clone()?),
        pid: peer_cred(&app)
            .and_then(|c| u32::try_from(c.pid).ok())
            .filter(|&p| p > 0),
        listens: AtomicBool::new(false),
        serial: AtomicU32::new(0),
        asked: Mutex::new(HashMap::new()),
    });
    {
        let mut st = sh.state.lock().unwrap();
        st.clients.retain(|c| c.strong_count() > 0);
        st.clients.push(Arc::downgrade(&client));
    }
    // Either side closing ends both directions.
    let ends = [app.try_clone()?, bus.try_clone()?];
    let from_bus = {
        let (sh, client, bus) = (sh.clone(), client.clone(), bus.try_clone()?);
        let ends = [app.try_clone()?, bus.try_clone()?];
        std::thread::Builder::new()
            .name("bus-in".into())
            .spawn(move || {
                let r = from_bus(&sh, &client, Reader::new(bus));
                for e in &ends {
                    let _ = e.shutdown(std::net::Shutdown::Both);
                }
                r
            })?
    };
    let r = from_app(sh, &client, Reader::new(app), &bus);
    for e in &ends {
        let _ = e.shutdown(std::net::Shutdown::Both);
    }
    let _ = from_bus.join();
    r
}

/// The app's messages to the bus.
fn from_app(sh: &Shared, client: &Client, mut app: Reader, bus: &UnixStream) -> io::Result<()> {
    while let Some(m) = app.next()? {
        let h = &m.header;
        if h.kind == METHOD_CALL {
            if h.destination.as_deref() == Some(dbus::BUS)
                && h.member.as_deref() == Some("AddMatch")
            {
                let rule = m.strings(1).and_then(|v| v.into_iter().next());
                if rule.is_some_and(|r| r.contains(SETTINGS) || r.contains("SettingChanged")) {
                    client.listens.store(true, Ordering::Relaxed);
                }
            } else if h.path.as_deref() == Some(PORTAL_PATH)
                && h.interface.as_deref() == Some(SETTINGS)
            {
                note(sh, client, &m);
            } else if h.is(NOTIFICATIONS, "Notify") {
                notified(sh, client, &m);
            }
        }
        // Every call goes on to the bus; the answer comes back through `from_bus`.
        dbus::send(bus.as_raw_fd(), &m.bytes, &m.fds)?;
    }
    Ok(())
}

/// A Notify call (app, replaces id, icon, summary, body, ...): tells whoever listens.
fn notified(sh: &Shared, client: &Client, m: &Message) {
    let Some(f) = sh.notify.lock().unwrap().clone() else {
        return;
    };
    if !m.header.signature.starts_with("susss") {
        return;
    }
    let mut r = m.body();
    let (Ok(app), Ok(replaces), Ok(_), Ok(summary), Ok(body)) =
        (r.string(), r.u32(), r.string(), r.string(), r.string())
    else {
        return;
    };
    f(Notification {
        pid: client.pid,
        serial: m.header.serial,
        replaces,
        app: app.into(),
        summary: summary.into(),
        body: body.into(),
    });
}

/// A call to the portal's Settings: remembers the ones whose answers may get the forced scheme.
fn note(sh: &Shared, client: &Client, m: &Message) {
    let h = &m.header;
    client.listens.store(true, Ordering::Relaxed);
    let member = h.member.as_deref().unwrap_or_default();
    if sh.debug {
        let args = m.strings(2).map(|a| a.join(" ")).unwrap_or_default();
        eprintln!("[bus] {member} {args}");
    }
    if h.flags & NO_REPLY_EXPECTED != 0 {
        return;
    }
    let asked = match member {
        "ReadAll" => Asked::All,
        "Read" | "ReadOne" => {
            let Some([namespace, key]) = m.strings(2).and_then(|v| <[String; 2]>::try_from(v).ok())
            else {
                return;
            };
            if forced_value(&namespace, &key, 0).is_none() {
                return;
            }
            Asked::One {
                read: member == "Read",
                namespace,
            }
        }
        _ => return,
    };
    client.asked.lock().unwrap().insert(h.serial, asked);
}

/// The answer to a remembered call, with the forced scheme in it; None to pass it on as it is.
/// A scheme setting gets its value even when the portal does not know it (an error) or is not
/// running (the bus's error).
fn forced_answer(sh: &Shared, m: &Message, asked: &Asked) -> Option<Vec<u8>> {
    let h = &m.header;
    let (scheme, portal) = {
        let st = sh.state.lock().unwrap();
        (st.forced?, st.portal.clone())
    };
    match asked {
        Asked::All => (h.kind == METHOD_RETURN)
            .then(|| with_scheme(m, scheme).ok())
            .flatten(),
        Asked::One { read, namespace } => {
            let value = forced_value(namespace, KEY, scheme)?;
            let mut body = Wr::default();
            if *read {
                // Read wraps the value in one more variant.
                body.signature("v");
            }
            body.variant(&value);
            // From the portal, as its own answer would be (not from the bus, if it said the
            // portal is not running).
            let sender = match h.sender.as_deref() {
                Some(s) if s != dbus::BUS => Some(s.to_string()),
                _ => portal.or(Some(PORTAL.to_string())),
            };
            Some(dbus::build(
                &Out {
                    kind: METHOD_RETURN,
                    flags: NO_REPLY_EXPECTED,
                    serial: h.serial,
                    reply_serial: h.reply_serial,
                    destination: h.destination.as_deref(),
                    sender: sender.as_deref(),
                    signature: "v",
                    ..Out::default()
                },
                &body.b,
            ))
        }
    }
}

/// The bus's messages to the app.
fn from_bus(sh: &Shared, client: &Client, mut bus: Reader) -> io::Result<()> {
    while let Some(m) = bus.next()? {
        let h = &m.header;
        if matches!(h.kind, METHOD_RETURN | ERROR) {
            let asked = h
                .reply_serial
                .and_then(|r| client.asked.lock().unwrap().remove(&r));
            if let Some(asked) = asked {
                // The choice is read with the app's end locked: an announcement of a newer
                // choice then always comes after this answer, never before it.
                let out = client.out();
                match forced_answer(sh, &m, &asked) {
                    Some(bytes) => send(&out, &bytes, &[])?,
                    None => send(&out, &m.bytes, &m.fds)?,
                }
                continue;
            }
        } else if h.kind == SIGNAL
            && h.is(SETTINGS, "SettingChanged")
            && h.path.as_deref() == Some(PORTAL_PATH)
        {
            // The portal's own change of a scheme setting while a scheme is forced: dropped.
            let forced = sh.state.lock().unwrap().forced;
            let named = m.strings(2).unwrap_or_default();
            if let (Some(s), [ns, key]) = (forced, named.as_slice()) {
                if forced_value(ns, key, s).is_some() {
                    continue;
                }
            }
        }
        send(&client.out(), &m.bytes, &m.fds)?;
    }
    Ok(())
}

/// A ReadAll answer (`a{sa{sv}}`) with the scheme settings replaced.
fn with_scheme(m: &Message, scheme: u32) -> io::Result<Vec<u8>> {
    let h = &m.header;
    if h.signature != "a{sa{sv}}" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut r = m.body();
    let mut w = Wr::default();
    let n = r.u32()? as usize;
    r.align(8)?;
    let end = r.pos() + n;
    let outer = w.array_start("{sa{sv}}");
    while r.pos() < end {
        r.align(8)?;
        w.pad(8);
        let ns = r.string()?;
        w.string(ns);
        let n = r.u32()? as usize;
        r.align(8)?;
        let end = r.pos() + n;
        let inner = w.array_start("{sv}");
        while r.pos() < end {
            r.align(8)?;
            w.pad(8);
            let key = r.string()?;
            w.string(key);
            match forced_value(ns, key, scheme) {
                Some(v) => {
                    r.skip("v")?;
                    w.variant(&v);
                }
                None => r.copy("v", Some(&mut w))?,
            }
        }
        w.array_end(inner);
    }
    w.array_end(outer);
    Ok(dbus::build(
        &Out {
            kind: METHOD_RETURN,
            flags: h.flags,
            serial: h.serial,
            reply_serial: h.reply_serial,
            destination: h.destination.as_deref(),
            sender: h.sender.as_deref(),
            signature: &h.signature,
            ..Out::default()
        },
        &w.b,
    ))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::appearance::{DARK, LIGHT};
    use crate::dbus::{Conn, ERROR};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    const WAIT: Duration = Duration::from_secs(5);

    /// A bus of the test's own, gone when dropped.
    pub(crate) struct Bus {
        child: Child,
        pub(crate) address: String,
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    pub(crate) fn private_bus(dir: &Path) -> Option<Bus> {
        let socket = dir.join("bus");
        let conf = dir.join("bus.conf");
        std::fs::write(
            &conf,
            format!(
                r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path={}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>"#,
                socket.display()
            ),
        )
        .unwrap();
        let mut child = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", conf.display()))
            .args(["--nofork", "--nopidfile", "--print-address=1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let out = child.stdout.take();
        let bus = Bus {
            child,
            address: format!("unix:path={}", socket.display()),
        };
        // The daemon prints its address once it accepts connections. Its socket file appears
        // earlier (at bind, before listen), and a connection then is refused.
        let mut line = String::new();
        let printed = out
            .map(BufReader::new)?
            .read_line(&mut line)
            .is_ok_and(|n| n > 0);
        printed.then_some(bus)
    }

    /// xdg-desktop-portal's Settings, as far as the tests need it, and `test.Fd` to pass file
    /// descriptors both ways. `test.Control.Set(u)` changes its scheme and signals the change.
    fn fake_portal(address: &str, scheme: u32) -> String {
        let mut c = Conn::open(address, WAIT).unwrap();
        let mut body = Wr::default();
        body.string(PORTAL);
        body.u32(4);
        c.call(
            dbus::BUS,
            dbus::BUS_PATH,
            dbus::BUS,
            "RequestName",
            "su",
            &body.b,
            WAIT,
        )
        .unwrap();
        let name = c.name.clone();
        std::thread::spawn(move || {
            let mut scheme = scheme;
            while let Ok(Some(m)) = c.next() {
                let h = m.header.clone();
                if h.kind != METHOD_CALL {
                    continue;
                }
                let mut fds = Vec::new();
                let mut sig = "v";
                let mut body = Wr::default();
                let gnome = Value::Str(appearance::gnome_value(scheme).into());
                match h.member.as_deref().unwrap_or_default() {
                    "ReadOne" | "Read" => {
                        let args = m.strings(2).unwrap();
                        if h.member.as_deref() == Some("Read") {
                            body.signature("v");
                        }
                        if args[0] == NAMESPACE {
                            body.variant(&Value::U32(scheme));
                        } else {
                            body.variant(&gnome);
                        }
                    }
                    "ReadAll" => {
                        sig = "a{sa{sv}}";
                        let outer = body.array_start("{sa{sv}}");
                        for (ns, entries) in [
                            (
                                NAMESPACE,
                                vec![("contrast", Value::U32(0)), (KEY, Value::U32(scheme))],
                            ),
                            (
                                GNOME_NAMESPACE,
                                vec![
                                    (KEY, gnome),
                                    ("gtk-theme", Value::Str("Adwaita-dark".into())),
                                ],
                            ),
                        ] {
                            body.pad(8);
                            body.string(ns);
                            let inner = body.array_start("{sv}");
                            for (k, v) in entries {
                                body.pad(8);
                                body.string(k);
                                body.variant(&v);
                            }
                            body.array_end(inner);
                        }
                        body.array_end(outer);
                    }
                    "Set" => {
                        let mut r = m.body();
                        scheme = r.u32().unwrap();
                        let mut s = Wr::default();
                        s.string(NAMESPACE);
                        s.string(KEY);
                        s.variant(&Value::U32(scheme));
                        let serial = c.next_serial();
                        let signal = dbus::build(
                            &Out {
                                kind: SIGNAL,
                                serial,
                                path: Some(PORTAL_PATH),
                                interface: Some(SETTINGS),
                                member: Some("SettingChanged"),
                                signature: "ssv",
                                ..Out::default()
                            },
                            &s.b,
                        );
                        c.send(&signal, &[]).unwrap();
                        sig = "";
                    }
                    // Sends the read end of a pipe that says "down".
                    "Pipe" => {
                        let (r, mut w) = std::io::pipe().unwrap();
                        w.write_all(b"down").unwrap();
                        fds.push(OwnedFd::from(r));
                        sig = "h";
                        body.u32(0);
                    }
                    // Reads what the app's file descriptor says and answers it back.
                    "Echo" => {
                        let mut got = String::new();
                        std::fs::File::from(m.fds.into_iter().next().unwrap())
                            .read_to_string(&mut got)
                            .unwrap();
                        sig = "s";
                        body.string(&got);
                    }
                    _ => continue,
                }
                let serial = c.next_serial();
                let reply = dbus::build(
                    &Out {
                        kind: METHOD_RETURN,
                        serial,
                        reply_serial: Some(h.serial),
                        destination: h.sender.as_deref(),
                        signature: sig,
                        unix_fds: fds.len() as u32,
                        ..Out::default()
                    },
                    &body.b,
                );
                c.send(&reply, &fds).unwrap();
            }
        });
        name
    }

    fn read(c: &mut Conn, member: &str, ns: &str) -> Message {
        c.call(
            PORTAL,
            PORTAL_PATH,
            SETTINGS,
            member,
            "ss",
            &dbus::strings(&[ns, KEY]),
            WAIT,
        )
        .unwrap()
    }

    fn scheme_of(m: &Message) -> Value {
        let mut r = m.body();
        let mut sig = r.signature().unwrap();
        if sig == "v" {
            sig = r.signature().unwrap();
        }
        match sig {
            "u" => Value::U32(r.u32().unwrap()),
            _ => Value::Str(r.string().unwrap().into()),
        }
    }

    /// Every scheme setting in a ReadAll answer.
    fn read_all(c: &mut Conn) -> Vec<(String, Value)> {
        let m = c
            .call(
                PORTAL,
                PORTAL_PATH,
                SETTINGS,
                "ReadAll",
                "as",
                &{
                    let mut w = Wr::default();
                    let at = w.array_start("s");
                    w.string(NAMESPACE);
                    w.string(GNOME_NAMESPACE);
                    w.array_end(at);
                    w.b
                },
                WAIT,
            )
            .unwrap();
        let mut out = Vec::new();
        let mut r = m.body();
        let n = r.u32().unwrap() as usize;
        r.align(8).unwrap();
        let end = r.pos() + n;
        while r.pos() < end {
            r.align(8).unwrap();
            let ns = r.string().unwrap().to_string();
            let n = r.u32().unwrap() as usize;
            r.align(8).unwrap();
            let end = r.pos() + n;
            while r.pos() < end {
                r.align(8).unwrap();
                let key = r.string().unwrap();
                let sig = r.signature().unwrap();
                let v = match sig {
                    "u" => Value::U32(r.u32().unwrap()),
                    "s" => Value::Str(r.string().unwrap().into()),
                    other => panic!("unexpected {other}"),
                };
                if key == KEY {
                    out.push((ns.clone(), v));
                }
            }
        }
        out
    }

    /// The SettingChanged signals that reach `c` before the bus answers a call made after them.
    fn changes(c: &mut Conn) -> Vec<(String, Value, Option<String>)> {
        let serial = c
            .call_async(dbus::BUS, dbus::BUS_PATH, dbus::BUS, "GetId", "", &[], 0)
            .unwrap();
        let mut out = Vec::new();
        loop {
            let m = c.next().unwrap().unwrap();
            if m.header.reply_serial == Some(serial) {
                return out;
            }
            if m.header.kind == SIGNAL && m.header.is(SETTINGS, "SettingChanged") {
                let mut r = m.body();
                let ns = r.string().unwrap().to_string();
                r.string().unwrap();
                let v = match r.signature().unwrap() {
                    "u" => Value::U32(r.u32().unwrap()),
                    _ => Value::Str(r.string().unwrap().into()),
                };
                out.push((ns, v, m.header.sender.clone()));
            }
        }
    }

    fn wait_for_changes(c: &mut Conn, n: usize) -> Vec<(String, Value, Option<String>)> {
        let end = Instant::now() + WAIT;
        let mut got = Vec::new();
        while got.len() < n && Instant::now() < end {
            got.extend(changes(c));
            std::thread::sleep(Duration::from_millis(20));
        }
        got
    }

    #[test]
    fn passes_the_desktop_through_until_a_scheme_is_forced() {
        let dir = crate::testutil::tempdir("busproxy");
        let Some(bus) = private_bus(&dir) else {
            eprintln!("SKIP: no dbus-daemon");
            return;
        };
        let portal = fake_portal(&bus.address, DARK);
        let proxy = Proxy::start(&dir.join("proxy"), bus.address.clone()).unwrap();
        proxy.set_desktop(DARK, Some(portal.clone()));
        let mut app = Conn::open(&proxy.address(), WAIT).unwrap();
        assert!(app.name.starts_with(':'), "a unique name from the real bus");
        app.add_match(&format!(
            "type='signal',interface='{SETTINGS}',member='SettingChanged'"
        ))
        .unwrap();

        // Following the desktop: the portal's own answers.
        assert_eq!(
            scheme_of(&read(&mut app, "ReadOne", NAMESPACE)),
            Value::U32(DARK)
        );
        assert_eq!(
            scheme_of(&read(&mut app, "Read", NAMESPACE)),
            Value::U32(DARK)
        );
        assert_eq!(
            read_all(&mut app),
            vec![
                (NAMESPACE.into(), Value::U32(DARK)),
                (GNOME_NAMESPACE.into(), Value::Str("prefer-dark".into()))
            ]
        );

        // Light forced: answered, filled in, and announced from the portal's name.
        proxy.set_forced(Some(LIGHT));
        let got = wait_for_changes(&mut app, 2);
        assert_eq!(
            got,
            vec![
                (NAMESPACE.into(), Value::U32(LIGHT), Some(portal.clone())),
                (
                    GNOME_NAMESPACE.into(),
                    Value::Str("prefer-light".into()),
                    Some(portal.clone())
                )
            ]
        );
        let one = read(&mut app, "ReadOne", NAMESPACE);
        assert_eq!(scheme_of(&one), Value::U32(LIGHT));
        assert_eq!(one.header.sender.as_deref(), Some(portal.as_str()));
        assert_eq!(one.header.destination.as_deref(), Some(app.name.as_str()));
        assert_eq!(
            scheme_of(&read(&mut app, "Read", NAMESPACE)),
            Value::U32(LIGHT)
        );
        assert_eq!(
            scheme_of(&read(&mut app, "ReadOne", GNOME_NAMESPACE)),
            Value::Str("prefer-light".into())
        );
        assert_eq!(
            read_all(&mut app),
            vec![
                (NAMESPACE.into(), Value::U32(LIGHT)),
                (GNOME_NAMESPACE.into(), Value::Str("prefer-light".into()))
            ]
        );

        // The desktop changes underneath: the app does not hear it while light is forced.
        let mut desk = Conn::open(&bus.address, WAIT).unwrap();
        let set = |c: &mut Conn, v: u32| {
            let mut b = Wr::default();
            b.u32(v);
            c.call(PORTAL, PORTAL_PATH, "test.Control", "Set", "u", &b.b, WAIT)
                .unwrap();
        };
        set(&mut desk, LIGHT);
        proxy.set_desktop(LIGHT, None);
        assert_eq!(changes(&mut app), vec![]);

        // Back to the desktop's, which is light now too: nothing to announce.
        proxy.set_forced(None);
        assert_eq!(changes(&mut app), vec![]);
        // And the desktop's own changes reach the app again.
        set(&mut desk, DARK);
        proxy.set_desktop(DARK, None);
        let got = wait_for_changes(&mut app, 1);
        assert_eq!(
            got,
            vec![(NAMESPACE.into(), Value::U32(DARK), Some(portal))]
        );
        assert_eq!(
            scheme_of(&read(&mut app, "ReadOne", NAMESPACE)),
            Value::U32(DARK)
        );
    }

    #[test]
    fn hears_a_portal_that_starts_late() {
        let dir = crate::testutil::tempdir("busproxy-late");
        let Some(bus) = private_bus(&dir) else {
            eprintln!("SKIP: no dbus-daemon");
            return;
        };
        // A call nobody answers times out (the socket's EAGAIN), rather than failing.
        let mut me = Conn::open(&bus.address, WAIT).unwrap();
        let name = me.name.clone();
        let serial = me
            .call_async(&name, "/", "test.Nobody", "Hm", "", &[], 0)
            .unwrap();
        let e = me.reply_to(serial, Duration::from_millis(200)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);

        // No portal yet: the desktop is dark by default, and no name to announce from.
        let desktop = appearance::Desktop::open(&bus.address, Duration::from_millis(200)).unwrap();
        assert_eq!((desktop.scheme, desktop.portal.clone()), (DARK, None));
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || desktop.watch(move |s, p| tx.send((s, p)).unwrap()));
        // The portal starts, dark: no new scheme, but its name has to reach the proxy.
        let portal = fake_portal(&bus.address, DARK);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), (DARK, Some(portal.clone())));
        // Its changes come from it.
        let mut desk = Conn::open(&bus.address, WAIT).unwrap();
        let mut b = Wr::default();
        b.u32(LIGHT);
        desk.call(PORTAL, PORTAL_PATH, "test.Control", "Set", "u", &b.b, WAIT)
            .unwrap();
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), (LIGHT, Some(portal)));
    }

    #[test]
    fn announces_quick_choices_in_order() {
        let dir = crate::testutil::tempdir("busproxy-order");
        let Some(bus) = private_bus(&dir) else {
            eprintln!("SKIP: no dbus-daemon");
            return;
        };
        let portal = fake_portal(&bus.address, DARK);
        let proxy = Proxy::start(&dir.join("proxy"), bus.address.clone()).unwrap();
        proxy.set_desktop(DARK, Some(portal));
        let mut app = Conn::open(&proxy.address(), WAIT).unwrap();
        app.add_match(&format!("type='signal',interface='{SETTINGS}'"))
            .unwrap();
        let _ = changes(&mut app);
        let choices = [LIGHT, DARK, LIGHT, DARK, LIGHT];
        for c in choices {
            proxy.set_forced(Some(c));
        }
        let got: Vec<Value> = wait_for_changes(&mut app, 2 * choices.len())
            .into_iter()
            .filter(|(ns, _, _)| ns == NAMESPACE)
            .map(|(_, v, _)| v)
            .collect();
        assert_eq!(got, choices.map(Value::U32).to_vec());
        assert_eq!(
            scheme_of(&read(&mut app, "ReadOne", NAMESPACE)),
            Value::U32(LIGHT)
        );
    }

    #[test]
    fn answers_for_a_portal_that_is_not_running() {
        let dir = crate::testutil::tempdir("busproxy-noportal");
        let Some(bus) = private_bus(&dir) else {
            eprintln!("SKIP: no dbus-daemon");
            return;
        };
        let proxy = Proxy::start(&dir.join("proxy"), bus.address.clone()).unwrap();
        let mut app = Conn::open(&proxy.address(), WAIT).unwrap();
        // Following the desktop: the bus's own error, untouched.
        let serial = app
            .call_async(
                PORTAL,
                PORTAL_PATH,
                SETTINGS,
                "ReadOne",
                "ss",
                &dbus::strings(&[NAMESPACE, KEY]),
                0,
            )
            .unwrap();
        assert_eq!(app.reply_to(serial, WAIT).unwrap().header.kind, ERROR);
        // Dark forced: the value, from the portal's name.
        proxy.set_forced(Some(DARK));
        let m = read(&mut app, "Read", GNOME_NAMESPACE);
        assert_eq!(scheme_of(&m), Value::Str("prefer-dark".into()));
        assert_eq!(m.header.sender.as_deref(), Some(PORTAL));
    }

    #[test]
    fn answers_after_the_reply_to_hello() {
        // sd-bus sends its Hello and a first call without waiting, and wants Hello's reply first.
        let dir = crate::testutil::tempdir("busproxy-hello");
        let Some(bus) = private_bus(&dir) else {
            eprintln!("SKIP: no dbus-daemon");
            return;
        };
        let portal = fake_portal(&bus.address, DARK);
        let proxy = Proxy::start(&dir.join("proxy"), bus.address.clone()).unwrap();
        proxy.set_desktop(DARK, Some(portal));
        proxy.set_forced(Some(LIGHT));
        let mut s = dbus::connect(&proxy.address()).unwrap();
        s.set_read_timeout(Some(WAIT)).unwrap();
        dbus::client_auth(&mut s).unwrap();
        let call = |serial, dest, path, iface, member, sig, body: &[u8]| {
            dbus::build(
                &Out {
                    kind: METHOD_CALL,
                    serial,
                    path: Some(path),
                    interface: Some(iface),
                    member: Some(member),
                    destination: Some(dest),
                    signature: sig,
                    ..Out::default()
                },
                body,
            )
        };
        let mut both = call(1, dbus::BUS, dbus::BUS_PATH, dbus::BUS, "Hello", "", &[]);
        both.extend(call(
            2,
            PORTAL,
            PORTAL_PATH,
            SETTINGS,
            "ReadOne",
            "ss",
            &dbus::strings(&[NAMESPACE, KEY]),
        ));
        s.write_all(&both).unwrap();
        let mut r = Reader::new(s);
        let first = r.next().unwrap().unwrap();
        assert_eq!(first.header.reply_serial, Some(1));
        let name = first.strings(1).unwrap().remove(0);
        let second = loop {
            let m = r.next().unwrap().unwrap();
            if m.header.reply_serial == Some(2) {
                break m;
            }
        };
        assert_eq!(scheme_of(&second), Value::U32(LIGHT));
        assert_eq!(second.header.destination.as_deref(), Some(name.as_str()));
    }

    #[test]
    fn passes_file_descriptors_both_ways() {
        let dir = crate::testutil::tempdir("busproxy-fd");
        let Some(bus) = private_bus(&dir) else {
            eprintln!("SKIP: no dbus-daemon");
            return;
        };
        fake_portal(&bus.address, DARK);
        let proxy = Proxy::start(&dir.join("proxy"), bus.address.clone()).unwrap();
        let mut app = Conn::open(&proxy.address(), WAIT).unwrap();

        let m = app
            .call(PORTAL, PORTAL_PATH, "test.Fd", "Pipe", "", &[], WAIT)
            .unwrap();
        assert_eq!(m.fds.len(), 1);
        let mut got = String::new();
        std::fs::File::from(m.fds.into_iter().next().unwrap())
            .read_to_string(&mut got)
            .unwrap();
        assert_eq!(got, "down");

        let (r, mut w) = std::io::pipe().unwrap();
        w.write_all(b"up").unwrap();
        drop(w);
        let serial = app.next_serial();
        let call = dbus::build(
            &Out {
                kind: METHOD_CALL,
                serial,
                path: Some(PORTAL_PATH),
                interface: Some("test.Fd"),
                member: Some("Echo"),
                destination: Some(PORTAL),
                signature: "h",
                unix_fds: 1,
                ..Out::default()
            },
            &0u32.to_le_bytes(),
        );
        app.send(&call, &[OwnedFd::from(r)]).unwrap();
        let m = app.reply_to(serial, WAIT).unwrap();
        assert_ne!(m.header.kind, ERROR);
        assert_eq!(m.strings(1).unwrap(), vec!["up"]);
    }

    #[test]
    fn other_clients_work_through_it() {
        // GDBus and sd-bus (which sends its whole handshake at once), as the real apps' libraries.
        let dir = crate::testutil::tempdir("busproxy-tools");
        let Some(bus) = private_bus(&dir) else {
            eprintln!("SKIP: no dbus-daemon");
            return;
        };
        let portal = fake_portal(&bus.address, DARK);
        let proxy = Proxy::start(&dir.join("proxy"), bus.address.clone()).unwrap();
        proxy.set_desktop(DARK, Some(portal));
        proxy.set_forced(Some(LIGHT));
        let run = |program: &str, args: &[&str]| -> Option<String> {
            let out = Command::new(program).args(args).output().ok()?;
            assert!(
                out.status.success(),
                "{program}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
        };
        let address = proxy.address();
        let gdbus = run(
            "gdbus",
            &[
                "call",
                "--address",
                &address,
                "--dest",
                PORTAL,
                "--object-path",
                PORTAL_PATH,
                "--method",
                "org.freedesktop.portal.Settings.ReadOne",
                NAMESPACE,
                KEY,
            ],
        );
        if let Some(out) = gdbus {
            assert_eq!(out, "(<uint32 2>,)");
        }
        let busctl = run(
            "busctl",
            &[
                &format!("--address={address}"),
                "call",
                PORTAL,
                PORTAL_PATH,
                SETTINGS,
                "ReadOne",
                "ss",
                GNOME_NAMESPACE,
                KEY,
            ],
        );
        if let Some(out) = busctl {
            assert_eq!(out, "v s \"prefer-light\"");
        }
    }

    #[test]
    fn hears_the_apps_notifications() {
        let dir = crate::testutil::tempdir("busproxy-notify");
        let Some(bus) = private_bus(&dir) else {
            eprintln!("SKIP: no dbus-daemon");
            return;
        };
        let proxy = Proxy::start(&dir.join("proxy"), bus.address.clone()).unwrap();
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        proxy.on_notify(Some(Arc::new(move |n| {
            let _ = tx.lock().unwrap().send(n);
        })));
        let mut app = Conn::open(&proxy.address(), WAIT).unwrap();
        let notify = |app: &mut Conn, summary: &str| {
            let mut w = Wr::default();
            w.string("Telegram Desktop");
            w.u32(0);
            w.string("");
            w.string(summary);
            w.string("xin chào");
            let at = w.array_start("s");
            w.array_end(at);
            let at = w.array_start("{sv}");
            w.array_end(at);
            w.u32(u32::MAX); // -1: the server's timeout
            // No notification server on this bus: the call still passed through, so an error.
            let answer = app.call(
                NOTIFICATIONS,
                "/org/freedesktop/Notifications",
                NOTIFICATIONS,
                "Notify",
                "susssasa{sv}i",
                &w.b,
                WAIT,
            );
            let e = answer.unwrap_err().to_string();
            assert!(e.contains("ServiceUnknown"), "{e}");
        };
        notify(&mut app, "Nguyễn A");
        let n = rx.recv_timeout(WAIT).unwrap();
        assert_eq!(
            (n.app.as_str(), n.summary.as_str(), n.body.as_str()),
            ("Telegram Desktop", "Nguyễn A", "xin chào")
        );
        assert_eq!(n.pid, Some(std::process::id()));
        // No one listening: nothing heard, the call still goes through.
        proxy.on_notify(None);
        notify(&mut app, "B");
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn escapes_its_address() {
        assert_eq!(
            address_of(Path::new("/run/user/1000/chathub-me.bus")),
            "unix:path=/run/user/1000/chathub-me.bus"
        );
        assert_eq!(
            address_of(Path::new("/tmp/a,b;c")),
            "unix:path=/tmp/a%2cb%3bc"
        );
    }
}
