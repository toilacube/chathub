//! TDLib through its JSON interface (libtdjson), loaded at run time: telegram-cli builds and
//! its tests run without TDLib, and says where to get it when it is missing.

use std::ffi::{CStr, CString, c_char, c_double, c_int};
use std::path::PathBuf;

use anyhow::{Context, Result, anyhow};
use serde_json::Value;

/// What the server needs of TDLib: requests out, answers and updates in. A trait, so the
/// server's logic is tested with a stand-in.
pub trait Td: Send + Sync {
    fn send(&self, request: &Value);
    /// The next answer or update, or None after `timeout` seconds.
    fn receive(&self, timeout: f64) -> Option<Value>;
}

type CreateClientId = unsafe extern "C" fn() -> c_int;
type Send_ = unsafe extern "C" fn(c_int, *const c_char);
type Receive = unsafe extern "C" fn(c_double) -> *const c_char;
type Execute = unsafe extern "C" fn(*const c_char) -> *const c_char;

pub struct TdJson {
    // Kept loaded for as long as the functions below may be called.
    _lib: libloading::Library,
    send: Send_,
    receive: Receive,
    client: c_int,
}

/// Where libtdjson is looked for: `TELEGRAM_CLI_TDJSON`, next to telegram-cli, ~/.local/lib,
/// the system's library directories.
pub fn candidates() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(p) = std::env::var_os("TELEGRAM_CLI_TDJSON") {
        v.push(PathBuf::from(p));
        return v;
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(PathBuf::from))
    {
        v.push(dir.join("libtdjson.so"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        v.push(PathBuf::from(home).join(".local/lib/libtdjson.so"));
    }
    for d in ["/usr/local/lib", "/usr/lib", "/usr/lib/x86_64-linux-gnu"] {
        v.push(PathBuf::from(d).join("libtdjson.so"));
    }
    v
}

/// Where libtdjson is, or why telegram-cli cannot work.
pub fn installed() -> Result<PathBuf> {
    candidates()
        .into_iter()
        .find(|p| p.exists())
        .ok_or_else(|| {
            anyhow!(
                "TDLib (libtdjson.so) is not installed: build it into ~/.local/lib \
             (telegram-cli/README.md) or point TELEGRAM_CLI_TDJSON at it"
            )
        })
}

impl TdJson {
    pub fn load() -> Result<TdJson> {
        let path = installed()?;
        // SAFETY: libtdjson's initialisers have no requirements of their caller.
        let lib = unsafe { libloading::Library::new(&path) }
            .with_context(|| format!("loading {}", path.display()))?;
        // SAFETY: the signatures are td_json_client.h's.
        unsafe {
            let create: CreateClientId = *lib.get(b"td_create_client_id\0")?;
            let send: Send_ = *lib.get(b"td_send\0")?;
            let receive: Receive = *lib.get(b"td_receive\0")?;
            let execute: Execute = *lib.get(b"td_execute\0")?;
            // TDLib's own log: errors only, to a file, never to the terminal.
            let quiet = CString::new(
                serde_json::json!({"@type": "setLogVerbosityLevel", "new_verbosity_level": 1})
                    .to_string(),
            )?;
            execute(quiet.as_ptr());
            let log = crate::paths::data_dir().join("tdlib.log");
            let to_file = CString::new(
                serde_json::json!({"@type": "setLogStream", "log_stream": {
                    "@type": "logStreamFile", "path": log, "max_file_size": 1 << 22,
                    "redirect_stderr": false}})
                .to_string(),
            )?;
            execute(to_file.as_ptr());
            let client = create();
            Ok(TdJson {
                _lib: lib,
                send,
                receive,
                client,
            })
        }
    }
}

impl Td for TdJson {
    fn send(&self, request: &Value) {
        let Ok(s) = CString::new(request.to_string()) else {
            return;
        };
        // SAFETY: td_send copies the string; the client id is ours.
        unsafe { (self.send)(self.client, s.as_ptr()) }
    }

    fn receive(&self, timeout: f64) -> Option<Value> {
        // SAFETY: td_receive returns a string valid until its next call, which only this
        // thread makes (the server has one receiver).
        let p = unsafe { (self.receive)(timeout) };
        if p.is_null() {
            return None;
        }
        let s = unsafe { CStr::from_ptr(p) }.to_string_lossy();
        serde_json::from_str(&s).ok()
    }
}
