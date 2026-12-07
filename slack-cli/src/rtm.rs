//! Slack's real-time websocket (rtm.connect): new messages, reactions, edits as they happen.
//! `events` reconnects after drops and stops when the callback returns false.

use crate::slack::{P, Slack};
use anyhow::Result;
use serde_json::{Value, json};
use std::net::TcpStream;
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

fn set_timeout(ws: &WebSocket<MaybeTlsStream<TcpStream>>, t: Duration) {
    let tcp = match ws.get_ref() {
        MaybeTlsStream::Plain(s) => s,
        MaybeTlsStream::Rustls(s) => s.get_ref(),
        _ => return,
    };
    let _ = tcp.set_read_timeout(Some(t));
}

fn connect(s: &Slack) -> Result<WebSocket<MaybeTlsStream<TcpStream>>> {
    use tungstenite::client::IntoClientRequest;
    let r = s.call("rtm.connect", P::new().s("batch_presence_aware", 1))?;
    let url = r["url"].as_str().unwrap_or("");
    let mut req = url.into_client_request()?;
    req.headers_mut().insert("cookie", s.ws.cookie.parse()?);
    let (ws, _) = tungstenite::connect(req)?;
    set_timeout(&ws, Duration::from_secs(5));
    Ok(ws)
}

pub enum Status {
    Connected,
    Dropped,
}

/// Run until `on_event` returns false. `on_status` hears about (re)connections.
pub fn events(
    s: &Slack,
    mut on_event: impl FnMut(&Value) -> bool,
    mut on_status: impl FnMut(Status),
) -> Result<()> {
    let mut attempt = 0u64;
    loop {
        let mut ws = match connect(s) {
            Ok(ws) => ws,
            Err(e) => {
                if e.to_string().contains("session is no longer valid") {
                    return Err(e);
                }
                attempt += 1;
                std::thread::sleep(Duration::from_secs((2 * attempt).min(30)));
                continue;
            }
        };
        attempt = 0;
        on_status(Status::Connected);
        let mut last_ping = Instant::now();
        loop {
            if last_ping.elapsed() > Duration::from_secs(30) {
                last_ping = Instant::now();
                let ping = json!({"id": chrono::Utc::now().timestamp_millis(), "type": "ping"})
                    .to_string();
                if ws.send(Message::text(ping)).is_err() {
                    break;
                }
            }
            match ws.read() {
                Ok(Message::Text(t)) => {
                    let Ok(e) = serde_json::from_str::<Value>(&t) else {
                        continue;
                    };
                    if e["type"] == "goodbye" {
                        break;
                    }
                    if !on_event(&e) {
                        let _ = ws.close(None);
                        return Ok(());
                    }
                }
                Ok(Message::Close(_)) => break,
                Ok(_) => {}
                Err(tungstenite::Error::Io(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    // a quiet moment: check whether the caller still wants events
                    if !on_event(&json!({"type": "_tick"})) {
                        let _ = ws.close(None);
                        return Ok(());
                    }
                }
                Err(_) => break,
            }
        }
        on_status(Status::Dropped);
    }
}

/// Message events worth showing: new messages, bots, files, broadcasts.
pub fn is_new_message(e: &Value) -> bool {
    e["type"] == "message"
        && match e["subtype"].as_str() {
            None => true,
            Some(st) => matches!(
                st,
                "bot_message" | "file_share" | "thread_broadcast" | "me_message"
            ),
        }
}
