//! `chathub-rune --start|--stop|--state <app>`: asks the running Chathub to start, turn off or
//! report one of its desktop apps, as the Qt app's command (zalo-cli uses it). One line over a
//! Unix socket next to the Wayland socket: "<verb> <app>\n", answered "ok[ <text>]" or
//! "error <text>".

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;

pub fn path(socket: &str) -> PathBuf {
    let dir = std::env::var("XDG_RUNTIME_DIR")
        .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned());
    PathBuf::from(dir).join(format!("{socket}.control"))
}

/// Serves commands on a thread; `handle` answers each "<verb> <app>" line.
pub fn serve(
    socket: &str,
    handle: impl Fn(String) -> String + Send + 'static,
) -> std::io::Result<()> {
    let p = path(socket);
    // A socket left by a Chathub that crashed: nothing answers on it any more.
    if UnixStream::connect(&p).is_err() {
        let _ = std::fs::remove_file(&p);
    }
    let listener = UnixListener::bind(&p)?;
    std::thread::Builder::new()
        .name("control".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut line = String::new();
                if BufReader::new(&stream).read_line(&mut line).is_err() {
                    continue;
                }
                let reply = handle(line.trim().to_string());
                let _ = (&stream).write_all(format!("{reply}\n").as_bytes());
            }
        })?;
    Ok(())
}

/// Removes the socket (on quit).
pub fn remove(socket: &str) {
    let _ = std::fs::remove_file(path(socket));
}

/// The client side: sends one command and returns the process exit code.
pub fn send(socket: &str, args: &[String]) -> i32 {
    if args.len() != 2 {
        eprintln!("usage: chathub-rune --start|--stop|--state telegram|slack|zalo");
        return 2;
    }
    let verb = args[0].trim_start_matches("--");
    let Ok(mut stream) = UnixStream::connect(path(socket)) else {
        eprintln!("Chathub is not running");
        return 3;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    if stream
        .write_all(format!("{verb} {}\n", args[1]).as_bytes())
        .is_err()
    {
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
        serve(&socket, |line| match parse(&line) {
            Ok(("state", app)) => format!("ok {app} running"),
            Ok(_) => "ok".into(),
            Err(e) => e,
        })
        .unwrap();
        assert_eq!(send(&socket, &["--state".into(), "zalo".into()]), 0);
        assert_eq!(send(&socket, &["--stop".into(), "zalo".into()]), 0);
        assert_eq!(send(&socket, &["--stop".into(), "skype".into()]), 1);
        assert_eq!(send(&socket, &["--stop".into()]), 2);
        assert_eq!(send("nobody-here", &["--state".into(), "zalo".into()]), 3);
        remove(&socket);
        assert!(!path(&socket).exists());
    }

    #[test]
    fn reads_commands() {
        assert_eq!(parse("start telegram"), Ok(("start", "telegram")));
        assert!(parse("start").is_err());
        assert!(parse("reboot zalo").is_err());
        assert!(parse("stop messenger").is_err());
    }
}
