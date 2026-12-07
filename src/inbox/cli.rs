//! `chathub --inbox`: the inbox from the terminal (and from Claude Code), read from the feed
//! file the running Chathub writes.
//!
//! ```text
//! chathub --inbox [-n 20] [service...]   the latest messages, oldest first
//! chathub --inbox --watch [service...]   then new ones as they come (Ctrl-C ends)
//! chathub --inbox --status               which adapter watches which service
//! --json                                 one JSON object per line
//! ```

use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::time::Duration;

use serde_json::Value;

use super::{feed_path, local, status_path};

const USAGE: &str = "usage: chathub --inbox [-n N] [--watch] [--json] [--status] [service...]";

pub fn run(socket: &str, args: &[String]) -> i32 {
    let mut n = 20usize;
    let (mut watch, mut json, mut status) = (false, false, false);
    let mut services = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-n" => match it.next().and_then(|v| v.parse().ok()) {
                Some(v) => n = v,
                None => {
                    eprintln!("{USAGE}");
                    return 2;
                }
            },
            "-f" | "--watch" => watch = true,
            "--json" => json = true,
            "--status" => status = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            s if s.starts_with('-') => {
                eprintln!("{USAGE}");
                return 2;
            }
            s => services.push(s.to_string()),
        }
    }
    if status {
        return print_status(socket, json);
    }
    let path = feed_path(socket);
    let Ok(file) = std::fs::File::open(&path) else {
        eprintln!("No inbox yet: Chathub is not running, or has not seen a message.");
        return 3;
    };
    let wanted = |v: &Value| {
        services.is_empty() || services.iter().any(|s| v["service"].as_str() == Some(s))
    };
    let mut reader = BufReader::new(file);
    let mut lines: Vec<Value> = Vec::new();
    let mut line = String::new();
    // The newest time seen: after a trim, only what is newer is printed.
    let mut last_at = 0i64;
    while reader.read_line(&mut line).unwrap_or(0) > 0 {
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            last_at = last_at.max(v["at"].as_i64().unwrap_or(0));
            if wanted(&v) {
                lines.push(v);
            }
        }
        line.clear();
    }
    for v in &lines[lines.len().saturating_sub(n)..] {
        print(v, json);
    }
    if !watch {
        return 0;
    }
    // Follow the file; Chathub trims it now and then (a new, shorter file under the same name).
    let mut pos = reader.stream_position().unwrap_or(0);
    let mut ino = inode(&path);
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let now = inode(&path);
        let Ok(mut f) = std::fs::File::open(&path) else {
            continue;
        };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        let trimmed = now != ino;
        if trimmed {
            ino = now;
            pos = 0;
        } else if len <= pos {
            continue;
        }
        let _ = f.seek(SeekFrom::Start(pos));
        let mut r = BufReader::new(f);
        loop {
            line.clear();
            let read = r.read_line(&mut line).unwrap_or(0);
            if read == 0 || !line.ends_with('\n') {
                break;
            }
            pos += read as u64;
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let at = v["at"].as_i64().unwrap_or(0);
            // A trimmed file starts with what was printed already.
            if trimmed && at <= last_at {
                continue;
            }
            last_at = last_at.max(at);
            if wanted(&v) {
                print(&v, json);
            }
        }
    }
}

fn inode(path: &std::path::Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).map(|m| m.ino()).unwrap_or(0)
}

fn print(v: &Value, json: bool) {
    if json {
        println!("{v}");
    } else {
        println!("{}", line(v));
    }
}

/// "2026-12-07 10:04  zalo  Nhóm Dev · Bình: deploy xong"
pub fn line(v: &Value) -> String {
    let (y, mo, d, h, mi) = local(v["at"].as_i64().unwrap_or(0));
    let chat = v["chat"].as_str().unwrap_or_default();
    let who = if v["outgoing"].as_bool().unwrap_or(false) {
        Some("me")
    } else {
        v["sender"].as_str()
    };
    let head = match who {
        Some(w) if !w.is_empty() && w != chat => format!("{chat} · {w}"),
        _ => chat.to_string(),
    };
    let text = v["text"].as_str().unwrap_or_default().replace('\n', " ⏎ ");
    format!(
        "{y}-{mo:02}-{d:02} {h:02}:{mi:02}  {:<9} {head}: {text}",
        v["service"].as_str().unwrap_or_default()
    )
}

fn print_status(socket: &str, json: bool) -> i32 {
    let Ok(text) = std::fs::read_to_string(status_path(socket)) else {
        eprintln!("Chathub is not running");
        return 3;
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        eprintln!("chathub: the inbox status cannot be read");
        return 1;
    };
    if json {
        println!("{v}");
        return 0;
    }
    for a in v["adapters"].as_array().into_iter().flatten() {
        let name = a["name"].as_str().unwrap_or_default();
        let owned: Vec<&str> = v["owners"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, o)| o.as_str() == Some(name))
            .map(|(s, _)| s.as_str())
            .collect();
        let state = if a["up"].as_bool().unwrap_or(false) {
            "up".to_string()
        } else {
            match a["detail"].as_str() {
                Some(d) if !d.is_empty() => format!("down: {d}"),
                _ => "down".into(),
            }
        };
        let mut owned = owned;
        owned.sort();
        println!(
            "{name:<15} {state:<40} watches: {}",
            if owned.is_empty() {
                "-".into()
            } else {
                owned.join(", ")
            }
        );
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prints_a_line_per_message() {
        let v: Value = serde_json::from_str(
            r#"{"at":0,"service":"zalo","chat":"Nhóm Dev","sender":"Bình","text":"a\nb","outgoing":false}"#,
        )
        .unwrap();
        let l = line(&v);
        assert!(l.ends_with("zalo      Nhóm Dev · Bình: a ⏎ b"), "{l}");
        let v: Value = serde_json::from_str(
            r#"{"at":0,"service":"x","chat":"Bình","sender":null,"text":"hi","outgoing":false}"#,
        )
        .unwrap();
        assert!(line(&v).ends_with("x         Bình: hi"));
    }
}
