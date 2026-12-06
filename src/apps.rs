//! What runs for each native service (Telegram, Slack, Zalo): the program, its arguments and
//! environment, read from an environment map so tests can point it at a fake home. A port of
//! `NativeHost::apps` in the Qt app.

use std::collections::HashMap;
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct App {
    pub id: String,
    pub program: String,
    pub args: Vec<String>,
    /// Added to the environment; an empty value removes the variable.
    pub env: Vec<(String, String)>,
    /// Why it cannot start, when it cannot.
    pub missing: String,
    /// The executable of a copy running outside Chathub: a resolved path, or `<dir>/**/<file>`
    /// for a file of that name anywhere under a directory of that name (see
    /// [`exe_matches_path`]). Empty: never looked for.
    pub exe: String,
    /// Arguments that ask a running copy to quit (Telegram's -quit); others get SIGTERM.
    pub quit_args: Vec<String>,
    /// The app's icon file for the sidebar (PNG), when it is installed; empty: none found.
    pub icon: String,
    /// A snap (Ubuntu): it may connect only to Wayland sockets named `wayland-<digit>…`.
    pub snap: bool,
}

pub type Env = HashMap<String, String>;

/// Where snaps' commands are (Ubuntu's Telegram and Slack snaps).
const SNAP_BIN: &str = "/snap/bin";

pub fn system_env() -> Env {
    std::env::vars().collect()
}

fn first_existing(paths: &[String]) -> String {
    paths
        .iter()
        .find(|p| Path::new(p).is_file())
        .cloned()
        .unwrap_or_default()
}

fn canonical(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    std::fs::canonicalize(path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The apps, in catalog order of their ids. `CHATHUB_PROFILE_DIR`, when set, gives each app a
/// throwaway profile under it; `CHATHUB_APP_<ID>="program arg..."` replaces an app's command.
pub fn apps(env: &Env) -> Vec<App> {
    let home = env
        .get("HOME")
        .cloned()
        .unwrap_or_else(|| std::env::var("HOME").unwrap_or_default());
    let profiles = env.get("CHATHUB_PROFILE_DIR").cloned().unwrap_or_default();
    // Apps unpacked for the user live in ~/.local/share, also when Chathub runs with its own
    // XDG_DATA_HOME.
    let mut data = vec![format!("{home}/.local/share")];
    if let Some(xdg) = env
        .get("XDG_DATA_HOME")
        .filter(|x| !x.is_empty() && **x != data[0])
    {
        data.insert(0, xdg.clone());
    }
    let in_data = |rel: &str| {
        data.iter()
            .map(|d| format!("{d}/{rel}"))
            .collect::<Vec<_>>()
    };
    // The icons the apps install, as the Qt app finds them.
    let icon = |user: &[&str], system: &[&str]| {
        let mut paths: Vec<String> = user.iter().flat_map(|r| in_data(r)).collect();
        paths.extend(system.iter().map(|s| s.to_string()));
        first_existing(&paths)
    };
    const ICONS: &str = "icons/hicolor/512x512/apps";

    let mut telegram = App {
        id: "telegram".into(),
        ..App::default()
    };
    let mut candidates = in_data("telegram/Telegram/Telegram");
    candidates.push("/usr/bin/telegram-desktop".into());
    candidates.push(format!("{SNAP_BIN}/telegram-desktop"));
    telegram.program = first_existing(&candidates);
    telegram
        .env
        .push(("QT_QPA_PLATFORM".into(), "wayland".into()));
    if !profiles.is_empty() {
        telegram.args = vec!["-workdir".into(), format!("{profiles}/telegram")];
    }
    if telegram.program.is_empty() {
        telegram.missing = "Telegram Desktop is not installed. Get it from telegram.org into ~/.local/share/telegram, or install telegram-desktop.".into();
    }
    telegram.exe = canonical(&telegram.program);
    telegram.quit_args = vec!["-quit".into()];
    telegram.icon = icon(
        &[
            "icons/hicolor/256x256/apps/org.telegram.desktop.png",
            &format!("{ICONS}/telegram.png"),
        ],
        &[
            "/usr/share/icons/hicolor/512x512/apps/org.telegram.desktop.png",
            "/usr/share/icons/hicolor/256x256/apps/telegram.png",
            "/snap/telegram-desktop/current/meta/gui/icon.png",
        ],
    );

    let mut slack = App {
        id: "slack".into(),
        ..App::default()
    };
    let mut candidates = in_data("slack-desktop/slack");
    candidates.push("/usr/lib/slack/slack".into());
    candidates.push(format!("{SNAP_BIN}/slack"));
    slack.program = first_existing(&candidates);
    slack.args = vec![
        "--ozone-platform=wayland".into(),
        "--enable-wayland-ime".into(),
        "--wayland-text-input-version=3".into(),
    ];
    if !profiles.is_empty() {
        slack.args.push(format!("--user-data-dir={profiles}/slack"));
    }
    if slack.program.is_empty() {
        slack.missing = "The Slack app is not installed. Unpack slack.com's .deb into ~/.local/share/slack-desktop, or install slack-desktop.".into();
    }
    slack.exe = canonical(&slack.program);
    slack.icon = icon(
        &[&format!("{ICONS}/slack.png")],
        &[
            "/usr/share/pixmaps/slack.png",
            "/snap/slack/current/usr/share/pixmaps/slack.png",
        ],
    );

    let mut zalo = App {
        id: "zalo".into(),
        ..App::default()
    };
    zalo.program = first_existing(&[format!("{home}/.local/bin/zalo"), "/usr/bin/zalo".into()]);
    if !profiles.is_empty() {
        // Zalo keeps its data in $XDG_CONFIG_HOME/ZaloData; its API socket must not be zalo-cli's.
        zalo.env
            .push(("XDG_CONFIG_HOME".into(), format!("{profiles}/zalo")));
        zalo.env.push((
            "ZALO_API_SOCKET".into(),
            format!("{profiles}/zalo/api.sock"),
        ));
    }
    if zalo.program.is_empty() {
        zalo.missing = "Zalo for Linux is not installed (zalo-linux: bin/install-user).".into();
    }
    // The launcher execs zalo-linux's Electron, so the running copy is that Electron.
    zalo.exe = "/zalo-linux/**/electron".into();
    zalo.icon = icon(
        &[&format!("{ICONS}/zalo-linux.png")],
        &["/usr/share/icons/hicolor/512x512/apps/zalo-linux.png"],
    );

    let mut out = vec![zalo, slack, telegram];
    for app in &mut out {
        // A snap's command is /usr/bin/snap; the running copy is the binary inside the snap.
        if let Some(name) = app.program.strip_prefix(&format!("{SNAP_BIN}/")) {
            app.snap = true;
            app.exe = match name {
                "telegram-desktop" => "/snap/telegram-desktop/**/telegram-desktop".into(),
                "slack" => "/snap/slack/**/slack".into(),
                _ => String::new(),
            };
        }
        // With their own profiles the apps run beside the desktop's copies.
        if !profiles.is_empty() {
            app.exe.clear();
        }
        let key = format!("CHATHUB_APP_{}", app.id.to_uppercase());
        let Some(cmd) = env.get(&key).filter(|c| !c.trim().is_empty()) else {
            continue;
        };
        let mut parts = split_command(cmd);
        app.program = parts.remove(0);
        app.args = parts;
        app.missing.clear();
        app.exe.clear();
        app.quit_args.clear();
        app.snap = crate::web::snap_name(&app.program).is_some();
    }
    out
}

/// Whether the executable path of a process (as `/proc/<pid>/exe` shows it; an updated binary
/// shows as "path (deleted)") is the app's `exe`: the same path, or for `<dir>/**/<file>` a
/// file named `<file>` somewhere under a directory named `<dir>`.
pub fn exe_matches_path(exe: &str, path: &str) -> bool {
    if exe.is_empty() {
        return false;
    }
    let path = path.strip_suffix(" (deleted)").unwrap_or(path);
    match exe.split_once("/**/") {
        None => path == exe,
        Some((dir, file)) => {
            let dir = format!("{dir}/");
            path.find(&dir).is_some_and(|i| {
                let rest = &path[i + dir.len()..];
                rest == file || rest.ends_with(&format!("/{file}"))
            })
        }
    }
}

/// Splits a command line as `QProcess::splitCommand` does: on spaces, with double quotes
/// grouping words and `""` inside quotes meaning one quote.
pub fn split_command(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut has = false;
    let mut chars = cmd.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cur.push('"');
            }
            '"' => {
                quoted = !quoted;
                has = true;
            }
            c if c.is_whitespace() && !quoted => {
                if has || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => cur.push(c),
        }
    }
    if has || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The Wayland socket name of Chathub's compositor (unique per user).
pub fn socket_name(env: &Env) -> String {
    env.get("CHATHUB_WAYLAND_SOCKET")
        .cloned()
        .unwrap_or_else(|| {
            format!(
                "chathub-rune-{}",
                env.get("USER").map_or("user", |u| u.as_str())
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &str) {
        std::fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }

    #[test]
    fn finds_the_desktop_apps() {
        // Apps unpacked under ~/.local/share are found even with another XDG_DATA_HOME; a
        // profile dir keeps every app's data under it.
        let home = crate::testutil::tempdir("apps");
        let h = home.to_string_lossy().to_string();
        write(&format!("{h}/.local/share/telegram/Telegram/Telegram"));
        write(&format!("{h}/.local/share/slack-desktop/slack"));
        write(&format!(
            "{h}/.local/share/icons/hicolor/512x512/apps/slack.png"
        ));
        let mut env = Env::new();
        env.insert("HOME".into(), h.clone());
        env.insert("XDG_DATA_HOME".into(), format!("{h}/elsewhere"));
        env.insert("CHATHUB_PROFILE_DIR".into(), "/p".into());
        let by_id = |env: &Env| {
            apps(env)
                .into_iter()
                .map(|a| (a.id.clone(), a))
                .collect::<HashMap<_, _>>()
        };
        let found = by_id(&env);
        assert_eq!(
            found["telegram"].program,
            format!("{h}/.local/share/telegram/Telegram/Telegram")
        );
        assert_eq!(found["telegram"].args, vec!["-workdir", "/p/telegram"]);
        assert!(found["telegram"].missing.is_empty());
        // The sidebar shows the icon an app installed, else its letter.
        assert_eq!(
            found["slack"].icon,
            format!("{h}/.local/share/icons/hicolor/512x512/apps/slack.png")
        );
        assert!(
            found["zalo"].icon.is_empty() || found["zalo"].icon.starts_with("/usr/share/"),
            "{}",
            found["zalo"].icon
        );
        assert!(
            found["slack"]
                .args
                .contains(&"--user-data-dir=/p/slack".to_string())
        );
        assert!(
            found["slack"]
                .args
                .contains(&"--wayland-text-input-version=3".to_string())
        );
        if !Path::new("/usr/bin/zalo").exists() {
            assert!(!found["zalo"].missing.is_empty());
        }
        assert!(
            found["zalo"]
                .env
                .contains(&("ZALO_API_SOCKET".into(), "/p/zalo/api.sock".into()))
        );

        // CHATHUB_APP_<ID> replaces an app's command.
        env.insert("CHATHUB_APP_ZALO".into(), "/bin/sleep \"a b\"".into());
        let zalo = &by_id(&env)["zalo"];
        assert_eq!(zalo.program, "/bin/sleep");
        assert_eq!(zalo.args, vec!["a b"]);
        assert!(zalo.missing.is_empty());

        env.insert("USER".into(), "me".into());
        assert_eq!(socket_name(&env), "chathub-rune-me");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn looks_for_outside_copies_only_without_a_profile_dir() {
        let home = crate::testutil::tempdir("apps-exe");
        let h = home.to_string_lossy().to_string();
        write(&format!("{h}/.local/share/slack-desktop/slack"));
        let mut env = Env::new();
        env.insert("HOME".into(), h.clone());
        let slack = apps(&env).into_iter().find(|a| a.id == "slack").unwrap();
        assert_eq!(
            slack.exe,
            canonical(&format!("{h}/.local/share/slack-desktop/slack"))
        );
        let zalo = apps(&env).into_iter().find(|a| a.id == "zalo").unwrap();
        assert_eq!(zalo.exe, "/zalo-linux/**/electron");
        env.insert("CHATHUB_PROFILE_DIR".into(), "/p".into());
        assert!(apps(&env).into_iter().all(|a| a.exe.is_empty()));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn matches_running_executables() {
        let zalo = "/zalo-linux/**/electron";
        let at = "/home/u/Work/zalo-linux/build/electron/electron";
        assert!(exe_matches_path(zalo, at));
        assert!(exe_matches_path(zalo, &format!("{at} (deleted)")));
        assert!(exe_matches_path(zalo, "/opt/zalo-linux/electron"));
        // Not another app's Electron, nor a file that only starts with the name.
        assert!(!exe_matches_path(zalo, "/usr/lib/slack/electron"));
        assert!(!exe_matches_path(zalo, "/opt/zalo-linux/electron-helper"));
        assert!(!exe_matches_path(zalo, "/opt/my-zalo-linux/electron"));
        let slack = "/usr/lib/slack/slack";
        assert!(exe_matches_path(slack, slack));
        assert!(exe_matches_path(slack, "/usr/lib/slack/slack (deleted)"));
        assert!(!exe_matches_path(slack, "/usr/lib/slack/slack2"));
        assert!(!exe_matches_path("", "/usr/bin/foot"));
    }

    #[test]
    fn knows_snaps() {
        // The snaps' binaries, as /proc/<pid>/exe shows them on Ubuntu 24.04.
        let telegram = "/snap/telegram-desktop/**/telegram-desktop";
        let at = "/snap/telegram-desktop/7200/usr/bin/telegram-desktop";
        assert!(exe_matches_path(telegram, at));
        let slack = "/snap/slack/**/slack";
        assert!(exe_matches_path(
            slack,
            "/snap/slack/271/usr/lib/slack/slack"
        ));
        assert!(!exe_matches_path(telegram, "/usr/bin/snap"));
        // Not someone's own build in a folder of the same name.
        assert!(!exe_matches_path(slack, "/opt/slack/slack"));
        // A command from the environment is a snap when it is one of /snap/bin's.
        let mut env = Env::new();
        env.insert("HOME".into(), "/nonexistent".into());
        env.insert("CHATHUB_APP_SLACK".into(), "/snap/bin/slack --x".into());
        env.insert("CHATHUB_APP_TELEGRAM".into(), "/opt/telegram".into());
        let apps = apps(&env);
        assert!(apps.iter().find(|a| a.id == "slack").unwrap().snap);
        assert!(!apps.iter().find(|a| a.id == "telegram").unwrap().snap);
    }

    #[test]
    fn splits_commands_like_qprocess() {
        assert_eq!(
            split_command("foot -e \"a b\"  c"),
            vec!["foot", "-e", "a b", "c"]
        );
        assert_eq!(
            split_command("x \"say \"\"hi\"\"\" \"\""),
            vec!["x", "say \"hi\"", ""]
        );
        assert!(split_command("   ").is_empty());
    }
}
