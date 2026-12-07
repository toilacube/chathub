//! Where telegram-cli keeps things. `TELEGRAM_CLI_HOME` puts all of it in one directory
//! (tests, a second account).

use std::path::PathBuf;

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/".into()))
}

fn under(xdg: &str, fallback: &str, sub: &str) -> PathBuf {
    if let Some(h) = std::env::var_os("TELEGRAM_CLI_HOME") {
        return PathBuf::from(h).join(sub);
    }
    std::env::var_os(xdg)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(fallback))
        .join("telegram-cli")
}

/// TDLib's database (the session) and downloaded files: private to the user.
pub fn data_dir() -> PathBuf {
    under("XDG_DATA_HOME", ".local/share", "data")
}

/// app.json: the api_id and api_hash from my.telegram.org.
pub fn config_file() -> PathBuf {
    under("XDG_CONFIG_HOME", ".config", "config").join("app.json")
}

/// The server's socket and its log.
pub fn runtime_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("TELEGRAM_CLI_HOME") {
        return PathBuf::from(h).join("run");
    }
    match std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) {
        Some(p) if p.is_absolute() => p.join("telegram-cli"),
        // SAFETY: getuid cannot fail.
        _ => std::env::temp_dir().join(format!("telegram-cli-{}", unsafe { libc::getuid() })),
    }
}

pub fn socket() -> PathBuf {
    runtime_dir().join("server.sock")
}

/// A directory only the user can enter, and of the user's own. In /tmp (the runtime directory
/// without XDG_RUNTIME_DIR), where anyone could have made it first, it must not be a link
/// either; elsewhere a link (dotfiles, another disk) is fine.
pub fn private_dir(p: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(p)?;
    let m = if p.starts_with(std::env::temp_dir()) {
        std::fs::symlink_metadata(p)?
    } else {
        std::fs::metadata(p)?
    };
    // SAFETY: getuid cannot fail.
    if !m.is_dir() || m.uid() != unsafe { libc::getuid() } {
        return Err(std::io::Error::other(format!(
            "{} is not a directory of this user's own",
            p.display()
        )));
    }
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))
}
