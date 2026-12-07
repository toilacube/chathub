//! Where the Slack session comes from: a Slack client already signed in on this computer. Each
//! workspace's token (`xoxc-…`) is in the client's localStorage (`localConfig_v2`), and the
//! session cookie `d` that goes with it is in its cookie database. Nothing is copied: every
//! command reads them fresh, so a sign-out or re-login in the app takes effect at once.

use anyhow::{Context, Result, anyhow, bail};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug)]
pub struct Source {
    pub name: &'static str,
    pub dir: PathBuf,
    /// Applications whose password in the desktop keyring encrypts "v11" cookies.
    pub keyring: &'static [&'static str],
}

#[derive(Clone, Debug)]
pub struct Workspace {
    pub id: String,
    pub name: String,
    pub domain: String,
    pub url: String,
    pub user_id: String,
    pub token: String,
    pub cookie: String,
    pub source: &'static str,
}

fn env_dir(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => home().join(fallback),
    }
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}
pub fn config_dir() -> PathBuf {
    env_dir("XDG_CONFIG_HOME", ".config")
}
pub fn data_dir() -> PathBuf {
    env_dir("XDG_DATA_HOME", ".local/share")
}
pub fn cache_dir() -> PathBuf {
    env_dir("XDG_CACHE_HOME", ".cache")
}

/// Slack desktop (Electron; Chathub runs it with its own profile when CHATHUB_PROFILE_DIR is
/// set) and the old Qt Chatdock's Slack. SLACK_CLI_PROFILE adds any other Chromium profile.
pub fn sources() -> Vec<Source> {
    let mut list = Vec::new();
    if let Some(p) = std::env::var_os("SLACK_CLI_PROFILE").filter(|p| !p.is_empty()) {
        list.push(Source {
            name: "custom",
            dir: PathBuf::from(p),
            keyring: &["Chromium", "Chrome", "chrome", "Slack"],
        });
    }
    if let Some(p) = std::env::var_os("CHATHUB_PROFILE_DIR").filter(|p| !p.is_empty()) {
        list.push(Source {
            name: "chathub",
            dir: PathBuf::from(p).join("slack"),
            keyring: &["Slack", "slack"],
        });
    }
    list.push(Source {
        name: "slack-desktop",
        dir: config_dir().join("Slack"),
        keyring: &["Slack", "slack"],
    });
    list.push(Source {
        name: "chatdock",
        dir: data_dir().join("chatdock/QtWebEngine/slack"),
        keyring: &[],
    });
    list.into_iter()
        .filter(|s| s.dir.join("Cookies").exists())
        .collect()
}

fn keyring_password(apps: &[&str]) -> Option<String> {
    for app in apps {
        let out = Command::new("secret-tool")
            .args(["lookup", "application", app])
            .output()
            .ok()?;
        if out.status.success() && !out.stdout.is_empty() {
            let pw = String::from_utf8_lossy(&out.stdout);
            return Some(pw.strip_suffix('\n').unwrap_or(&pw).to_string());
        }
    }
    None
}

/// Chromium's cookie encryption on Linux: "v10" uses a fixed password, "v11" one from the
/// desktop keyring. Databases from meta version 24 on put a SHA-256 of the host first.
pub fn decrypt_cookie(enc: &[u8], password: &str, meta_version: i64) -> Result<String> {
    use aes::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
    let mut key = [0u8; 16];
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password.as_bytes(), b"saltysalt", 1, &mut key);
    let mut out = cbc::Decryptor::<aes::Aes128>::new(&key.into(), &[b' '; 16].into())
        .decrypt_padded_vec_mut::<Pkcs7>(enc.get(3..).unwrap_or_default())
        .map_err(|_| anyhow!("cannot decrypt the cookie (wrong key)"))?;
    if meta_version >= 24 {
        out.drain(..32.min(out.len()));
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// A path as an SQLite URI.
fn sqlite_uri(path: &Path) -> String {
    let mut s = String::from("file:");
    for b in path.to_string_lossy().bytes() {
        match b {
            b'%' | b'?' | b'#' | b' ' => s.push_str(&format!("%{b:02X}")),
            _ => s.push(b as char),
        }
    }
    s + "?immutable=1"
}

fn read_cookies(src: &Source) -> Result<HashMap<String, String>> {
    use rusqlite::OpenFlags;
    // immutable=1: read without taking the lock the running app holds.
    let db = rusqlite::Connection::open_with_flags(
        sqlite_uri(&src.dir.join("Cookies")),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )?;
    let meta_version: i64 = db
        .query_row("select value from meta where key='version'", [], |r| {
            r.get::<_, String>(0)
        })
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut stmt = db.prepare(
        "select name, value, encrypted_value from cookies where host_key = '.slack.com' and name in ('d', 'd-s')",
    )?;
    let rows: Vec<(String, String, Vec<u8>)> = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get::<_, Option<Vec<u8>>>(2)?.unwrap_or_default(),
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut jar = HashMap::new();
    for (name, value, enc) in rows {
        let v = if !value.is_empty() || enc.is_empty() {
            value
        } else {
            let password = match enc.get(..3) {
                Some(b"v10") => "peanuts".to_string(),
                Some(b"v11") => keyring_password(src.keyring).ok_or_else(|| {
                    anyhow!(
                        "cannot decrypt {}'s cookies: no password for it in the keyring (secret-tool lookup application {})",
                        src.name,
                        src.keyring.first().unwrap_or(&"Slack")
                    )
                })?,
                _ => bail!("{}: unknown cookie encryption", src.name),
            };
            decrypt_cookie(&enc, &password, meta_version)?
        };
        jar.insert(name, v);
    }
    Ok(jar)
}

fn read_teams(src: &Source) -> Vec<Workspace> {
    let dir = src.dir.join("Local Storage/leveldb");
    let Some(raw) =
        crate::leveldb::local_storage_item(&dir, "https://app.slack.com", "localConfig_v2")
    else {
        return Vec::new();
    };
    let Ok(cfg) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Vec::new();
    };
    let order: Vec<&str> = cfg["orderedTeamIds"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let mut teams: Vec<Workspace> = cfg["teams"]
        .as_object()
        .map(|o| o.values().collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .filter(|t| t["token"].as_str().is_some_and(|s| s.starts_with("xox")))
        .map(|t| {
            let s = |k: &str| t[k].as_str().unwrap_or("").to_string();
            Workspace {
                id: s("id"),
                name: s("name"),
                domain: s("domain"),
                url: s("url"),
                user_id: s("user_id"),
                token: s("token"),
                cookie: String::new(),
                source: src.name,
            }
        })
        .collect();
    teams.sort_by_key(|t| order.iter().position(|o| *o == t.id).unwrap_or(usize::MAX));
    teams
}

/// All signed-in workspaces, and what went wrong with sources that have none. A workspace
/// signed in in two places is taken from the first source.
pub fn workspaces() -> (Vec<Workspace>, Vec<String>) {
    let mut out: Vec<Workspace> = Vec::new();
    let mut problems = Vec::new();
    for src in sources() {
        let teams = read_teams(&src);
        if teams.is_empty() {
            continue;
        }
        let jar = match read_cookies(&src).with_context(|| src.name) {
            Ok(j) => j,
            Err(e) => {
                problems.push(format!("{}: {:#}", src.name, e.root_cause()));
                continue;
            }
        };
        let Some(d) = jar.get("d").filter(|d| !d.is_empty()) else {
            problems.push(format!("{}: signed out (no session cookie)", src.name));
            continue;
        };
        let mut cookie = format!("d={d}");
        if let Some(ds) = jar.get("d-s").filter(|v| !v.is_empty()) {
            cookie.push_str(&format!("; d-s={ds}"));
        }
        for mut t in teams {
            if out.iter().any(|w| w.id == t.id) {
                continue;
            }
            t.cookie = cookie.clone();
            out.push(t);
        }
    }
    (out, problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decrypts_v10_cookies_with_the_host_hash() {
        use aes::cipher::{BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
        use sha2::Digest;
        let mut key = [0u8; 16];
        pbkdf2::pbkdf2_hmac::<sha1::Sha1>(b"peanuts", b"saltysalt", 1, &mut key);
        let mut plain = sha2::Sha256::digest(b".slack.com").to_vec();
        plain.extend(b"xoxd-abc");
        let enc = cbc::Encryptor::<aes::Aes128>::new(&key.into(), &[b' '; 16].into())
            .encrypt_padded_vec_mut::<Pkcs7>(&plain);
        let enc = [b"v10".to_vec(), enc].concat();
        assert_eq!(decrypt_cookie(&enc, "peanuts", 24).unwrap(), "xoxd-abc");
        assert!(
            decrypt_cookie(&enc, "wrong", 24).is_err()
                || decrypt_cookie(&enc, "wrong", 24).unwrap() != "xoxd-abc"
        );
    }

    #[test]
    fn uri_escapes_what_sqlite_would_read_as_syntax() {
        assert_eq!(
            sqlite_uri(Path::new("/a b/c?#%")),
            "file:/a%20b/c%3F%23%25?immutable=1"
        );
    }
}
