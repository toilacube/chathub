//! telegram-cli: Telegram from the terminal, signed in as you, through TDLib. A session of its
//! own (Telegram lists it under Devices as "telegram-cli"), held by one background process that
//! the commands start when they need it and that stops after ten minutes with nothing to do.

mod msg;
mod paths;
mod server;
mod td;

use std::io::{BufRead, BufReader, IsTerminal, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};

const AFTER: &str = "\
<chat> is \"me\" (Saved Messages), a chat's id, @username, or a chat's name (the whole name,
else a unique part of it). \"-\" as the text reads it from stdin.
First: create an app at https://my.telegram.org (API development tools), then
  telegram-cli setup --api-id <id> --api-hash -     (the hash on stdin)
  telegram-cli login                                (phone, the code Telegram sends, password)";

#[derive(Parser)]
#[command(name = "telegram-cli", version, about = "Telegram from the terminal, signed in as you", after_help = AFTER)]
struct Cli {
    /// Print JSON
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Save the app's api_id and api_hash from my.telegram.org
    Setup {
        #[arg(long)]
        api_id: i64,
        /// The hash, or "-" to read it from stdin
        #[arg(long)]
        api_hash: String,
    },
    /// Sign in: each run gives what Telegram asks for next (prompts when run in a terminal)
    Login {
        /// The phone number, with its country code (+84...)
        #[arg(long)]
        phone: Option<String>,
        /// The code Telegram sent (in the Telegram app, or by SMS)
        #[arg(long)]
        code: Option<String>,
        /// The two-step verification password, or "-" to read it from stdin
        #[arg(long)]
        password: Option<String>,
    },
    /// Whether it is signed in, and as whom
    Status,
    /// The chats of the main list, newest first
    Chats {
        #[arg(short = 'n', default_value_t = 30)]
        n: usize,
    },
    /// The last messages of a chat
    #[command(allow_negative_numbers = true)]
    Read {
        chat: String,
        #[arg(short = 'n', default_value_t = 20)]
        n: usize,
    },
    /// Send a text
    #[command(allow_negative_numbers = true)]
    Send { chat: String, text: String },
    /// Print each new message, in every chat, as it comes
    Watch,
    /// Stop the background process (it saves its state)
    Stop,
    #[command(hide = true)]
    Serve,
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli) {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    let json_out = cli.json;
    match cli.cmd {
        Cmd::Setup { api_id, api_hash } => setup(api_id, &api_hash),
        Cmd::Serve => serve(),
        Cmd::Stop => {
            let sock = paths::socket();
            match UnixStream::connect(&sock) {
                Ok(s) => {
                    let _ = ask_on(s, &json!({"cmd": "stop"}));
                    // It closes TDLib (up to 30 s), then removes its socket and exits: until
                    // then the next command would reach it, stopping.
                    let deadline = Instant::now() + Duration::from_secs(35);
                    while sock.exists() && Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    if sock.exists() {
                        bail!("telegram-cli's background process is still stopping");
                    }
                    println!("stopped");
                }
                Err(_) => println!("not running"),
            }
            Ok(())
        }
        Cmd::Status => {
            let v = ask(&json!({"cmd": "status"}))?;
            print_status(&v, json_out);
            Ok(())
        }
        Cmd::Login {
            phone,
            code,
            password,
        } => login(phone, code, password, json_out),
        Cmd::Chats { n } => {
            let v = ask(&json!({"cmd": "chats", "n": n}))?;
            if json_out {
                println!("{v}");
            } else {
                for c in v["chats"].as_array().into_iter().flatten() {
                    let unread = c["unread"].as_i64().unwrap_or(0);
                    println!(
                        "{:<16} {:<8} {:>4}  {}",
                        c["id"].as_str().unwrap_or(""),
                        c["kind"].as_str().unwrap_or(""),
                        if unread > 0 {
                            unread.to_string()
                        } else {
                            String::new()
                        },
                        c["name"].as_str().unwrap_or("")
                    );
                }
            }
            Ok(())
        }
        Cmd::Read { chat, n } => {
            let v = ask(&json!({"cmd": "read", "chat": chat, "n": n}))?;
            if json_out {
                println!("{v}");
            } else {
                println!("{}", v["chat"]["name"].as_str().unwrap_or(""));
                for m in v["messages"].as_array().into_iter().flatten() {
                    println!("{}", line(m));
                }
            }
            Ok(())
        }
        Cmd::Send { chat, text } => {
            let text = if text == "-" { stdin()? } else { text };
            let v = ask(&json!({"cmd": "send", "chat": chat, "text": text}))?;
            if json_out {
                println!("{v}");
            } else {
                println!(
                    "sent to {} ({})",
                    v["chat"]["name"].as_str().unwrap_or(""),
                    v["message"]["id"].as_str().unwrap_or("")
                );
            }
            Ok(())
        }
        Cmd::Watch => watch(json_out),
    }
}

fn stdin() -> Result<String> {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s)?;
    Ok(s)
}

/// "HH:MM name: text", the day too when it is not today.
fn line(m: &Value) -> String {
    let at = m["time"]
        .as_str()
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.with_timezone(&chrono::Local));
    let when = match at {
        Some(t) if t.date_naive() == chrono::Local::now().date_naive() => {
            t.format("%H:%M").to_string()
        }
        Some(t) => t.format("%d/%m %H:%M").to_string(),
        None => String::new(),
    };
    let who = if m["from"] == "me" {
        "me"
    } else {
        m["fromName"].as_str().unwrap_or("")
    };
    format!("{when} {who}: {}", m["text"].as_str().unwrap_or(""))
}

fn print_status(v: &Value, json_out: bool) {
    if json_out {
        println!("{v}");
        return;
    }
    match v["state"].as_str().unwrap_or("") {
        "Ready" => println!(
            "signed in as {} ({})",
            v["me"]["name"].as_str().unwrap_or(""),
            v["me"]["id"].as_str().unwrap_or("")
        ),
        "WaitPhoneNumber" => {
            println!("not signed in: telegram-cli login --phone <+84...>")
        }
        "WaitCode" => println!(
            "Telegram sent a code (in the Telegram app, else by SMS): telegram-cli login --code <code>"
        ),
        "WaitPassword" => {
            println!("two-step verification is on: telegram-cli login --password -   (on stdin)")
        }
        other => println!("Telegram waits for {other}"),
    }
}

fn login(
    mut phone: Option<String>,
    mut code: Option<String>,
    password: Option<String>,
    json_out: bool,
) -> Result<()> {
    let mut password = match password.as_deref() {
        Some("-") => Some(stdin()?.trim().to_string()),
        _ => password,
    };
    let prompt = |what: &str| -> Result<String> {
        eprint!("{what}: ");
        std::io::stderr().flush()?;
        let mut s = String::new();
        std::io::stdin().read_line(&mut s)?;
        Ok(s.trim().to_string())
    };
    let interactive =
        std::io::stdin().is_terminal() && phone.is_none() && code.is_none() && password.is_none();
    loop {
        let v = ask(
            &json!({"cmd": "login", "phone": phone.take(), "code": code.take(),
                             "password": password.take()}),
        )?;
        let state = v["state"].as_str().unwrap_or("").to_string();
        if !interactive || state == "Ready" {
            print_status(&v, json_out);
            return Ok(());
        }
        match state.as_str() {
            "WaitPhoneNumber" => phone = Some(prompt("phone number (+84...)")?),
            "WaitCode" => code = Some(prompt("the code Telegram sent")?),
            "WaitPassword" => password = Some(prompt("two-step verification password")?),
            _ => {
                print_status(&v, json_out);
                return Ok(());
            }
        }
    }
}

fn watch(json_out: bool) -> Result<()> {
    let stream = connect()?;
    let mut w = stream.try_clone()?;
    writeln!(w, "{}", json!({"cmd": "watch"}))?;
    // The process sends a blank line every 30 s when it has nothing (a message can take it a
    // minute: its sender's name and chat are looked up first). Nothing for minutes means it
    // hangs, and the watch ends with that instead of waiting for ever.
    stream.set_read_timeout(Some(WATCH_SILENCE))?;
    let mut lines = BufReader::new(stream).lines();
    let first: Value = serde_json::from_str(&lines.next().ok_or_else(|| anyhow!("no answer"))??)?;
    if let Some(e) = first["error"].as_str() {
        bail!("{e}");
    }
    if !json_out {
        eprintln!("watching every chat; Ctrl+C stops");
    }
    let mut out = std::io::stdout().lock();
    for l in lines {
        let l = match l {
            Ok(l) => l,
            Err(e) if timed_out(&e) => bail!(
                "telegram-cli's background process said nothing for {} s; it seems to hang",
                WATCH_SILENCE.as_secs()
            ),
            Err(e) => return Err(e.into()),
        };
        if l.trim().is_empty() {
            continue;
        }
        if json_out {
            writeln!(out, "{l}")?;
        } else {
            let m: Value = serde_json::from_str(&l)?;
            writeln!(
                out,
                "[{}] {}",
                m["chat"]["name"].as_str().unwrap_or(""),
                line(&m)
            )?;
        }
        out.flush()?;
    }
    bail!("telegram-cli's background process stopped")
}

fn setup(api_id: i64, api_hash: &str) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let hash = if api_hash == "-" {
        stdin()?.trim().to_string()
    } else {
        api_hash.to_string()
    };
    if hash.len() != 32 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("an api_hash is 32 hex digits, as my.telegram.org shows it");
    }
    let file = paths::config_file();
    paths::private_dir(file.parent().unwrap())?;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&file)?;
    // `mode` is for a new file only: one there already may have been readable by others.
    {
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    writeln!(f, "{}", json!({"api_id": api_id, "api_hash": hash}))?;
    println!("saved in {}; next: telegram-cli login", file.display());
    Ok(())
}

fn app() -> Result<(i64, String)> {
    let file = paths::config_file();
    let v: Value = std::fs::read_to_string(&file)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .ok_or_else(|| {
            anyhow!(
                "no Telegram app set up: create one at https://my.telegram.org, then \
                 telegram-cli setup --api-id <id> --api-hash -"
            )
        })?;
    Ok((
        v["api_id"].as_i64().unwrap_or(0),
        v["api_hash"].as_str().unwrap_or("").to_string(),
    ))
}

/// The server's socket, starting the server when it is not there.
fn connect() -> Result<UnixStream> {
    let sock = paths::socket();
    if let Ok(s) = UnixStream::connect(&sock) {
        return Ok(s);
    }
    app()?;
    td::installed()?;
    let dir = paths::runtime_dir();
    paths::private_dir(&dir)?;
    let log = std::fs::File::create(dir.join("server.log"))?;
    let exe = std::env::current_exe()?;
    {
        use std::os::unix::process::CommandExt;
        // A group of its own: whoever ran this command may stop its group, not the server.
        std::process::Command::new(exe)
            .arg("serve")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(log)
            .process_group(0)
            .spawn()
            .context("starting telegram-cli's background process")?;
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if let Ok(s) = UnixStream::connect(&sock) {
            return Ok(s);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let why = std::fs::read_to_string(dir.join("server.log")).unwrap_or_default();
    bail!(
        "telegram-cli's background process did not start{}",
        why.lines()
            .last()
            .map(|l| format!(": {l}"))
            .unwrap_or_default()
    )
}

fn ask(req: &Value) -> Result<Value> {
    ask_on(connect()?, req)
}

/// How long a command waits for the background process's answer. Its own TDLib requests give
/// up after 20 s each; this ends a command whose process hangs instead.
const ANSWER: Duration = Duration::from_secs(90);
/// How long a watch waits for a line before it takes the process for hung.
const WATCH_SILENCE: Duration = Duration::from_secs(300);

fn timed_out(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

fn ask_on(stream: UnixStream, req: &Value) -> Result<Value> {
    let mut w = stream.try_clone()?;
    writeln!(w, "{req}")?;
    stream.set_read_timeout(Some(ANSWER))?;
    let mut line = String::new();
    if let Err(e) = BufReader::new(stream).read_line(&mut line) {
        if timed_out(&e) {
            bail!(
                "telegram-cli's background process did not answer in {} s",
                ANSWER.as_secs()
            );
        }
        return Err(e.into());
    }
    if line.is_empty() {
        bail!("telegram-cli's background process stopped");
    }
    let v: Value = serde_json::from_str(&line)?;
    if let Some(e) = v["error"].as_str() {
        bail!("{e}");
    }
    Ok(v["result"].clone())
}

fn serve() -> Result<()> {
    use std::os::unix::io::AsRawFd;
    let (api_id, api_hash) = app()?;
    let run = paths::runtime_dir();
    paths::private_dir(&run)?;
    let data = paths::data_dir();
    paths::private_dir(&data)?;
    // One server: the second to start finds the lock taken and leaves.
    let lock = std::fs::File::create(run.join("server.lock"))?;
    // SAFETY: flock on a file we hold open for the life of the process.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Ok(());
    }
    let sock = paths::socket();
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock)?;
    let td = td::TdJson::load()?;
    let s = server::Server::new(
        Box::new(td),
        server::Params {
            api_id,
            api_hash,
            data_dir: data,
        },
    );
    let _keep = lock;
    s.run(listener)
}
