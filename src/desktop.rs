//! What Chathub hands to the desktop: notifications (with a click that opens the service), their
//! sound, and links for the system browser.
//!
//! `CHATHUB_DESKTOP=log` prints these instead, for tests: a test run never shows anything on the
//! desktop or opens a browser.

use std::process::{Command, Stdio};

fn log_only() -> bool {
    std::env::var("CHATHUB_DESKTOP").is_ok_and(|v| v == "log")
}

/// Shows a desktop notification; `on_click` runs (on another thread) when it is clicked.
pub fn notify(
    service: &str,
    title: &str,
    body: &str,
    sound: bool,
    on_click: impl FnOnce() + Send + 'static,
) {
    if log_only() {
        eprintln!(
            "[desktop] notify {service}: {title}: {body}{}",
            if sound { " (sound)" } else { "" }
        );
        return;
    }
    let mut cmd = Command::new("notify-send");
    cmd.arg("--app-name=Chathub")
        .arg(format!("--icon={}", icon_for(service)))
        .arg("--action=default=Open")
        .arg(title)
        .arg(body)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    match cmd.spawn() {
        Ok(child) => {
            let _ = std::thread::Builder::new()
                .name("notification".into())
                .spawn(move || {
                    // notify-send waits while the notification has actions and prints the one picked.
                    if let Ok(out) = child.wait_with_output() {
                        if String::from_utf8_lossy(&out.stdout).trim() == "default" {
                            on_click();
                        }
                    }
                });
        }
        Err(e) => eprintln!("[desktop] notify-send: {e}"),
    }
    if sound {
        play_sound();
    }
}

fn icon_for(service: &str) -> &'static str {
    match service {
        "telegram" => "telegram",
        "slack" => "slack",
        "whatsapp" => "whatsapp",
        _ => "mail-message-new",
    }
}

fn play_sound() {
    const SOUND: &str = "/usr/share/sounds/freedesktop/stereo/message-new-instant.oga";
    if std::path::Path::new(SOUND).exists() {
        let _ = Command::new("paplay")
            .arg(SOUND)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|mut c| {
                let _ = std::thread::Builder::new()
                    .name("sound".into())
                    .spawn(move || c.wait());
            });
    }
}

/// Opens a link in the system browser (links that leave a web service).
pub fn open_url(url: &str) {
    if log_only() {
        eprintln!("[desktop] open {url}");
        return;
    }
    // Only web links: never hand a file:// or custom scheme from a page to the desktop.
    if !(url.starts_with("https://") || url.starts_with("http://") || url.starts_with("mailto:")) {
        eprintln!("[desktop] not opening {url}");
        return;
    }
    match Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(mut c) => {
            let _ = std::thread::Builder::new()
                .name("xdg-open".into())
                .spawn(move || c.wait());
        }
        Err(e) => eprintln!("[desktop] xdg-open: {e}"),
    }
}
