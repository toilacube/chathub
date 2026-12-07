//! `chathub --start|--stop|--state <app>`: asks the running Chathub to start, turn off or
//! report one of its desktop apps, as the Qt app's command (zalo-cli uses it). One line over a
//! Unix socket next to the Wayland socket: "<verb> <app>\n", answered "ok[ <text>]" or
//! "error <text>". `chathub --cdp-url` ("cdp-url\n") answers with the AI agents' address, so only
//! the same user learns it.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;

fn uid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

/// In `$XDG_RUNTIME_DIR` (private to the user); without one, in the temp dir under a name
/// that holds the uid, so two users never share it.
pub fn path(socket: &str) -> PathBuf {
    match std::env::var("XDG_RUNTIME_DIR") {
        Ok(dir) if !dir.is_empty() => PathBuf::from(dir).join(format!("{socket}.control")),
        _ => std::env::temp_dir().join(format!("{socket}-{}.control", uid())),
    }
}

/// The uid of the process at the other end of a Unix socket.
fn peer_uid(stream: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: SO_PEERCRED fills a ucred of the given length on a valid socket fd.
    let r = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    (r == 0).then_some(cred.uid)
}

/// Serves commands on a thread, one at a time; `handle` answers each "<verb> <app>" line.
/// Only the same user may connect: the socket is 0600 and the peer's uid is checked.
pub fn serve(
    socket: &str,
    handle: impl Fn(String) -> String + Send + 'static,
) -> std::io::Result<Bound> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
    let p = path(socket);
    // A socket left by a Chathub that crashed: nothing listens on it any more. Anything else
    // there (a live Chathub, another user's file) is left alone, and bind fails.
    if let Ok(meta) = std::fs::symlink_metadata(&p) {
        let refused = matches!(UnixStream::connect(&p), Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused);
        if refused && meta.file_type().is_socket() && meta.uid() == uid() {
            let _ = std::fs::remove_file(&p);
        }
    }
    let listener = UnixListener::bind(&p)?;
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))?;
    let bound = Bound {
        ino: std::fs::symlink_metadata(&p)?.ino(),
        path: p,
    };
    let me = uid();
    std::thread::Builder::new()
        .name("control".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                if peer_uid(&stream) != Some(me) {
                    continue;
                }
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut line = String::new();
                if BufReader::new(&stream).read_line(&mut line).is_err() {
                    continue;
                }
                let reply = handle(line.trim().to_string());
                let _ = (&stream).write_all(format!("{reply}\n").as_bytes());
            }
        })?;
    Ok(bound)
}

/// The socket this process bound. Only it is removed on quit: a second Chathub that could not
/// bind must not take the first one's socket away when it exits.
pub struct Bound {
    path: PathBuf,
    ino: u64,
}

impl Bound {
    pub fn remove(self) {
        use std::os::unix::fs::MetadataExt;
        if std::fs::symlink_metadata(&self.path).is_ok_and(|m| m.ino() == self.ino) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// The client side: sends one command and returns the process exit code.
pub fn send(socket: &str, args: &[String]) -> i32 {
    let line = match args {
        [flag] if flag == CDP_URL_FLAG => CDP_URL.to_string(),
        [verb, app] if verb != CDP_URL_FLAG => {
            format!("{} {app}", verb.trim_start_matches("--"))
        }
        _ => {
            eprintln!(
                "usage: chathub --start|--stop|--state telegram|slack|zalo\n       chathub --cdp-url"
            );
            return 2;
        }
    };
    let Ok(mut stream) = UnixStream::connect(path(socket)) else {
        eprintln!("Chathub is not running");
        return 3;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    if stream.write_all(format!("{line}\n").as_bytes()).is_err() {
        eprintln!("Chathub is not running");
        return 3;
    }
    let mut reply = String::new();
    let _ = BufReader::new(&stream).read_line(&mut reply);
    let reply = reply.trim();
    if let Some(rest) = reply.strip_prefix("ok") {
        let rest = rest.trim();
        if !rest.is_empty() {
            println!("{rest}");
        }
        return 0;
    }
    eprintln!(
        "chathub: {}",
        reply
            .strip_prefix("error ")
            .unwrap_or(if reply.is_empty() { "no answer" } else { reply })
    );
    1
}

/// `chathub --cdp-url`: the AI agents' address (`src/agents.rs`), sent as this line.
pub const CDP_URL_FLAG: &str = "--cdp-url";
pub const CDP_URL: &str = "cdp-url";

/// What a command line asks for: (verb, app), or an error to send back.
pub fn parse(line: &str) -> Result<(&str, &str), String> {
    let (verb, app) = line
        .split_once(' ')
        .ok_or_else(|| format!("error bad command {line:?}"))?;
    if !matches!(verb, "start" | "stop" | "state") {
        return Err(format!("error unknown command {verb}"));
    }
    if !matches!(app, "zalo" | "slack" | "telegram") {
        return Err(format!("error unknown app {app}"));
    }
    Ok((verb, app))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_over_the_socket() {
        let dir = crate::testutil::tempdir("control");
        // SAFETY: tests that read XDG_RUNTIME_DIR run in this module only.
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", &dir) };
        let socket = format!("chathub-test-{}", std::process::id());
        let bound = serve(&socket, |line| {
            if line == CDP_URL {
                return "ok ws://127.0.0.1:1/devtools/browser/x".into();
            }
            match parse(&line) {
                Ok(("state", app)) => format!("ok {app} running"),
                Ok(_) => "ok".into(),
                Err(e) => e,
            }
        })
        .unwrap();
        assert_eq!(send(&socket, &["--cdp-url".into()]), 0);
        assert_eq!(send(&socket, &["--cdp-url".into(), "zalo".into()]), 2);
        // A second Chathub on the same socket cannot bind, and leaves the first one's alone.
        assert!(serve(&socket, |_| "ok".into()).is_err());
        assert!(path(&socket).exists());
        assert_eq!(send(&socket, &["--state".into(), "zalo".into()]), 0);
        assert_eq!(send(&socket, &["--stop".into(), "zalo".into()]), 0);
        assert_eq!(send(&socket, &["--stop".into(), "skype".into()]), 1);
        assert_eq!(send(&socket, &["--stop".into()]), 2);
        assert_eq!(send("nobody-here", &["--state".into(), "zalo".into()]), 3);
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path(&socket))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        bound.remove();
        assert!(!path(&socket).exists());

        // A stale socket (nothing listens) is replaced; a plain file is left alone.
        let stale = format!("{socket}-stale");
        drop(UnixListener::bind(path(&stale)).unwrap());
        // A child another test is starting can hold the listener until its exec (fork copies
        // the fd): wait until the socket is really dead, as a crashed Chathub's would be.
        let dead = (0..200).any(|_| match UnixStream::connect(path(&stale)) {
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => true,
            _ => {
                std::thread::sleep(Duration::from_millis(10));
                false
            }
        });
        assert!(dead, "the dropped listener still accepts after 2 s");
        let again = serve(&stale, |_| "ok".into()).unwrap();
        assert_eq!(send(&stale, &["--state".into(), "zalo".into()]), 0);
        again.remove();
        let file = format!("{socket}-file");
        std::fs::write(path(&file), "not a socket").unwrap();
        assert!(serve(&file, |_| "ok".into()).is_err());
        assert_eq!(
            std::fs::read_to_string(path(&file)).unwrap(),
            "not a socket"
        );
    }

    #[test]
    fn reads_commands() {
        assert_eq!(parse("start telegram"), Ok(("start", "telegram")));
        assert!(parse("start").is_err());
        assert!(parse("reboot zalo").is_err());
        assert!(parse("stop messenger").is_err());
    }
}
