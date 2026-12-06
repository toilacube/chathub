//! zalo-cli (from Zalo for Linux) reads and sends Zalo messages from the terminal or from Claude
//! Code through the Zalo running in Chathub. This finds it, its Claude Code skills and its MCP
//! server, and installs them for the Settings dialog (the Qt app's ZaloTools).

use std::collections::HashSet;
use std::io::Read;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::apps::Env;
use crate::i18n::{tr, trf};

/// What "Copy example commands" puts on the clipboard.
pub const EXAMPLES: &str = "\
zalo-cli status                      # is Zalo running, who is logged in
zalo-cli chats                       # conversations, newest first
zalo-cli read <chat> -n 30           # a name, any unique part, accents optional
zalo-cli read <chat> --since 7d
zalo-cli send <chat> \"text\"          # sends as you
zalo-cli send-file me ~/a.png        # \"me\" = My Documents
zalo-cli watch                       # new messages as they come
";

/// The wrappers put in ~/.local/bin, as zalo-linux's bin/install-user does.
const TOOLS: [&str; 2] = ["zalo-cli", "zalo-mcp"];

#[derive(Default)]
pub struct ZaloTools {
    env: Env,
    /// The Zalo for Linux install that has clients/ and skills/.
    pub source: Option<PathBuf>,
    pub cli_path: Option<PathBuf>,
    /// The skills that install brings (the folders in `source`/skills).
    pub skills: Vec<String>,
    pub skills_installed: bool,
    pub mcp_registered: bool,
    /// `claude mcp add` is running.
    pub busy: bool,
    pub error: String,
    /// The example commands were just copied: the click's number, or 0.
    pub copied: u64,
}

/// The `claude mcp add` runs for the configs without the server, off the UI thread.
pub struct McpJob {
    claude: PathBuf,
    mcp: PathBuf,
    /// Each config file and the environment its run gets.
    runs: Vec<(PathBuf, Env)>,
}

impl ZaloTools {
    /// Looks nothing up yet: `refresh` does, when the settings open.
    pub fn new(env: Env) -> Self {
        ZaloTools {
            env,
            ..Default::default()
        }
    }

    fn var(&self, name: &str) -> Option<&str> {
        self.env
            .get(name)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    }

    fn home(&self) -> PathBuf {
        PathBuf::from(self.var("HOME").unwrap_or("/tmp"))
    }

    fn find_tool(&self, name: &str) -> Option<PathBuf> {
        let path = self.var("PATH").unwrap_or("");
        std::env::split_paths(path)
            .map(|d| d.join(name))
            .chain([self.home().join(".local/bin").join(name)])
            .find(|p| is_executable(p))
            .map(|p| std::path::absolute(&p).unwrap_or(p))
    }

    /// Claude Code's config dirs: ~/.claude, $CLAUDE_CONFIG_DIR and the ~/.claude-* dirs in use.
    fn config_dirs(&self) -> Vec<PathBuf> {
        let home = self.home();
        let mut out = vec![home.join(".claude")];
        if let Some(dir) = self.var("CLAUDE_CONFIG_DIR") {
            out.push(PathBuf::from(dir));
        }
        // Other config dirs (CLAUDE_CONFIG_DIR=~/.claude-<name> in some shells).
        let mut others: Vec<PathBuf> = std::fs::read_dir(&home)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".claude-"))
            .map(|e| e.path())
            .filter(|d| d.is_dir() && d.join(".claude.json").exists())
            .collect();
        others.sort();
        out.extend(others);
        unique(out)
    }

    /// Each config dir's skills folder, without the same folder twice.
    fn skill_dirs(&self) -> Vec<PathBuf> {
        unique(
            self.config_dirs()
                .iter()
                .map(|d| d.join("skills"))
                .collect(),
        )
    }

    /// The config file `claude mcp add -s user` writes for each config dir (~/.claude.json for
    /// ~/.claude).
    fn claude_configs(&self) -> Vec<PathBuf> {
        let home = self.home();
        let default_dir = identity(&home.join(".claude"));
        unique(
            self.config_dirs()
                .iter()
                .map(|d| {
                    if identity(d) == default_dir {
                        home.join(".claude.json")
                    } else {
                        d.join(".claude.json")
                    }
                })
                .collect(),
        )
    }

    /// The configs without the zalo MCP server.
    fn missing_mcp_configs(&self) -> Vec<PathBuf> {
        self.claude_configs()
            .into_iter()
            .filter(|c| {
                let json = std::fs::read(c)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
                json.is_none_or(|j| j["mcpServers"].get("zalo").is_none())
            })
            .collect()
    }

    pub fn refresh(&mut self) {
        let home = self.home();
        let data = self
            .var("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"));
        self.source = [
            data.join("zalo-linux/current"),
            home.join(".local/share/zalo-linux/current"),
            PathBuf::from("/usr/lib/zalo-linux"),
        ]
        .into_iter()
        .find(|d| d.join("clients/zalo-cli.mjs").exists())
        .map(|d| std::path::absolute(&d).unwrap_or(d));
        self.cli_path = self.find_tool("zalo-cli");
        self.skills = match &self.source {
            Some(src) => {
                let mut s: Vec<String> = std::fs::read_dir(src.join("skills"))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|e| {
                        e.path().is_dir() && !e.file_name().to_string_lossy().starts_with('.')
                    })
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect();
                s.sort();
                s
            }
            None => Vec::new(),
        };
        let dirs = self.skill_dirs();
        self.skills_installed = !self.skills.is_empty()
            && dirs.iter().all(|d| {
                self.skills
                    .iter()
                    .all(|s| d.join(s).join("SKILL.md").exists())
            });
        // In every config: a shell with another CLAUDE_CONFIG_DIR would miss it.
        self.mcp_registered = self.missing_mcp_configs().is_empty();
    }

    /// Puts zalo-cli and zalo-mcp in ~/.local/bin (unless on PATH already) and links the skills
    /// into Claude Code's skill folders. A skill folder of the user's own stays as it is.
    pub fn install(&mut self) {
        self.error.clear();
        let Some(source) = self.source.clone() else {
            self.error = tr("Zalo for Linux is not installed (zalo-linux: bin/install-user).");
            return self.refresh();
        };
        let mut problems = Vec::new();
        let bin = self.home().join(".local/bin");
        for tool in TOOLS {
            if self.find_tool(tool).is_some() {
                continue;
            }
            let path = bin.join(tool);
            // Like zalo-linux's bin/install-user: run the version installed now.
            let quoted = source.to_string_lossy().replace('\'', r"'\''");
            let script = format!(
                "#!/bin/sh\n# Installed by Chathub; talks to the running Zalo.\n\
                 exec node \"$(readlink -f '{quoted}')/clients/{tool}.mjs\" \"$@\"\n"
            );
            let written = std::fs::create_dir_all(&bin)
                .and_then(|_| std::fs::write(&path, script))
                .and_then(|_| {
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                });
            if let Err(e) = written {
                problems.push(format!("{}: {e}", path.display()));
            }
        }
        for dir in self.skill_dirs() {
            let _ = std::fs::create_dir_all(&dir);
            for skill in &self.skills {
                let link = dir.join(skill);
                let is_link = link
                    .symlink_metadata()
                    .is_ok_and(|m| m.file_type().is_symlink());
                if is_link || link.exists() {
                    // Replaced: a link of ours (into a zalo-linux install) or one that leads
                    // nowhere.
                    let ours = is_link
                        && (!link.exists()
                            || std::fs::read_link(&link)
                                .is_ok_and(|t| t.to_string_lossy().contains("/zalo-linux/")));
                    if !ours {
                        if !link.join("SKILL.md").exists() {
                            problems.push(trf(
                                "%1 exists and was not made by Zalo for Linux; left as it is.",
                                &[&link.to_string_lossy()],
                            ));
                        }
                        continue;
                    }
                    let _ = std::fs::remove_file(&link);
                }
                if symlink(source.join("skills").join(skill), &link).is_err() {
                    problems.push(trf("Could not link %1", &[&link.to_string_lossy()]));
                }
            }
        }
        self.error = problems.join("\n");
        self.refresh();
    }

    /// Starts adding the zalo MCP server to every Claude config without it: the job to run off
    /// the UI thread, then `mcp_done` with what it returns. None, with the reason in `error`,
    /// when it cannot.
    pub fn start_mcp(&mut self) -> Option<McpJob> {
        self.error.clear();
        let Some(mcp) = self.find_tool("zalo-mcp") else {
            self.error = tr("Install zalo-cli first.");
            self.refresh();
            return None;
        };
        let Some(claude) = self.find_tool("claude") else {
            self.error = tr("Claude Code (claude) is not installed.");
            self.refresh();
            return None;
        };
        let default_config = identity(&self.home().join(".claude.json"));
        let runs = self
            .missing_mcp_configs()
            .into_iter()
            .map(|config| {
                let mut env = self.env.clone();
                // ~/.claude.json belongs to the default config dir; the others to theirs.
                if identity(&config) == default_config {
                    env.remove("CLAUDE_CONFIG_DIR");
                } else if let Some(dir) = config.parent() {
                    env.insert(
                        "CLAUDE_CONFIG_DIR".into(),
                        dir.to_string_lossy().into_owned(),
                    );
                }
                (config, env)
            })
            .collect();
        self.busy = true;
        Some(McpJob { claude, mcp, runs })
    }

    pub fn mcp_done(&mut self, errors: String) {
        self.busy = false;
        self.error = errors;
        self.refresh();
    }
}

impl McpJob {
    /// One `claude mcp add` per config, one after another; the failures, a line each.
    pub fn run(self) -> String {
        let mut errors = Vec::new();
        for (config, env) in self.runs {
            let mut cmd = Command::new(&self.claude);
            cmd.args(["mcp", "add", "--scope", "user", "zalo", "--"])
                .arg(&self.mcp)
                .env_clear()
                .envs(&env);
            if let Err(why) = run_quietly(cmd, Duration::from_secs(60)) {
                errors.push(format!("{}: {why}", config.display()));
            }
        }
        errors.join("\n")
    }
}

/// Runs a command that never gets input, killed if it takes longer than `limit`. On failure,
/// the last line it printed (or why it did not start).
fn run_quietly(mut cmd: Command, limit: Duration) -> Result<(), String> {
    let (mut out, w) = std::io::pipe().map_err(|e| e.to_string())?;
    let w2 = w.try_clone().map_err(|e| e.to_string())?;
    // Its own process group, so a timeout stops what it started too (claude may be a wrapper).
    cmd.stdin(Stdio::null())
        .stdout(w)
        .stderr(w2)
        .process_group(0);
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    // The command's copies of the pipe's write end go, so the read below ends with the child.
    drop(cmd);
    let group = child.id() as libc::pid_t;
    let kill_group = || unsafe {
        libc::kill(-group, libc::SIGKILL);
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        let _ = tx.send(s);
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() < limit => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                kill_group();
                let _ = child.wait();
                break None;
            }
        }
    };
    // Something it left behind may still hold the pipe: its group is stopped, and if the pipe
    // stays open even then (a holder outside the group), the error is the exit status alone.
    let text = rx.recv_timeout(Duration::from_secs(2)).unwrap_or_else(|_| {
        kill_group();
        rx.recv_timeout(Duration::from_secs(1)).unwrap_or_default()
    });
    let last = text.trim().lines().last().unwrap_or("").to_string();
    match status {
        Some(s) if s.success() => Ok(()),
        Some(s) if last.is_empty() => Err(s.to_string()),
        None if last.is_empty() => Err("timed out".into()),
        _ => Err(last),
    }
}

fn is_executable(p: &Path) -> bool {
    p.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The same file or folder through any links (~/.claude-hub/skills may be a link to
/// ~/.claude/skills); its absolute path while it does not exist.
fn identity(p: &Path) -> PathBuf {
    p.canonicalize()
        .unwrap_or_else(|_| std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()))
}

fn unique(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    paths
        .into_iter()
        .filter(|p| seen.insert(identity(p)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::tempdir;

    fn write(path: &Path, contents: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn env(home: &Path, path: &Path) -> Env {
        let mut env = Env::new();
        env.insert("HOME".into(), home.to_string_lossy().into_owned());
        env.insert("PATH".into(), path.to_string_lossy().into_owned());
        env
    }

    /// A Zalo for Linux install in `home` with the skills named.
    fn zalo_linux(h: &Path, skills: &[&str]) -> PathBuf {
        let src = h.join(".local/share/zalo-linux/current");
        write(&src.join("clients/zalo-cli.mjs"), "");
        for skill in skills {
            write(&src.join("skills").join(skill).join("SKILL.md"), "---\n");
        }
        // Not a skill.
        write(&src.join("skills/.cache/x"), "");
        src
    }

    #[test]
    fn installs_zalo_cli_and_skills_beside_the_users_own() {
        let h = &tempdir("zalotools");
        let src = zalo_linux(h, &["zalo", "zalo-send"]);
        // A folder of the user's own under a skill's name stays as it is.
        write(&h.join(".claude/skills/zalo-send/notes.txt"), "mine");
        // A second config dir in use: its skills folder links to someone else's skill (kept)
        // and one that leads nowhere (replaced).
        write(&h.join(".claude-work/.claude.json"), "{}");
        write(&h.join("other/zalo-send/SKILL.md"), "---\n");
        std::fs::create_dir_all(h.join(".claude-work/skills")).unwrap();
        symlink(
            h.join("other/zalo-send"),
            h.join(".claude-work/skills/zalo-send"),
        )
        .unwrap();
        symlink(h.join("gone"), h.join(".claude-work/skills/zalo")).unwrap();

        let mut tools = ZaloTools::new(env(h, &h.join("empty")));
        tools.refresh();
        assert_eq!(tools.source.as_deref(), Some(src.as_path()));
        assert_eq!(tools.skills, ["zalo", "zalo-send"]);
        assert!(tools.cli_path.is_none());
        assert!(!tools.skills_installed);

        tools.install();
        assert_eq!(tools.cli_path, Some(h.join(".local/bin/zalo-cli")));
        assert!(is_executable(&h.join(".local/bin/zalo-mcp")));
        let wrapper = std::fs::read_to_string(h.join(".local/bin/zalo-cli")).unwrap();
        assert!(wrapper.contains("/clients/zalo-cli.mjs"), "{wrapper}");
        let target = |p: &str| std::fs::read_link(h.join(p)).ok();
        assert_eq!(target(".claude/skills/zalo"), Some(src.join("skills/zalo")));
        assert_eq!(target(".claude/skills/zalo-send"), None);
        assert!(h.join(".claude/skills/zalo-send/notes.txt").exists());
        assert!(tools.error.contains("zalo-send"), "{}", tools.error);
        assert_eq!(
            target(".claude-work/skills/zalo"),
            Some(src.join("skills/zalo"))
        );
        assert_eq!(
            target(".claude-work/skills/zalo-send"),
            Some(h.join("other/zalo-send"))
        );
        assert!(!tools.skills_installed);
        assert!(!tools.mcp_registered);

        // Registered only once every config has it.
        let zalo = r#"{"mcpServers":{"zalo":{"command":"zalo-mcp"}}}"#;
        write(&h.join(".claude.json"), zalo);
        tools.refresh();
        assert!(!tools.mcp_registered);
        write(&h.join(".claude-work/.claude.json"), zalo);
        tools.refresh();
        assert!(tools.mcp_registered);
    }

    #[test]
    fn adds_the_mcp_server_to_every_config_with_its_own_config_dir() {
        let h = &tempdir("zalotools");
        zalo_linux(h, &["zalo"]);
        write(&h.join(".claude-work/.claude.json"), "{}");
        // A claude that records which config each run was for, and fails for one.
        let bin = h.join("bin");
        let log = h.join("calls");
        write(
            &bin.join("claude"),
            &format!(
                "#!/bin/sh\necho \"${{CLAUDE_CONFIG_DIR:-default}} $*\" >> '{}'\n\
                 [ -z \"$CLAUDE_CONFIG_DIR\" ] || {{ echo 'progress'; echo 'Error: no access' >&2; exit 1; }}\n",
                log.display()
            ),
        );
        std::fs::set_permissions(bin.join("claude"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let mut tools = ZaloTools::new(env(h, &bin));
        tools.refresh();

        // Nothing to add the server with yet.
        assert!(tools.start_mcp().is_none());
        assert_eq!(tools.error, tr("Install zalo-cli first."));

        tools.install();
        let job = tools.start_mcp().expect("a job");
        assert!(tools.busy);
        let errors = job.run();
        tools.mcp_done(errors);
        assert!(!tools.busy);
        let calls = std::fs::read_to_string(&log).unwrap();
        let mcp = h.join(".local/bin/zalo-mcp");
        assert!(
            calls.contains(&format!(
                "default mcp add --scope user zalo -- {}",
                mcp.display()
            )),
            "{calls}"
        );
        assert!(
            calls.contains(&format!("{} mcp add", h.join(".claude-work").display())),
            "{calls}"
        );
        // The failure names its config and the last line the command printed.
        assert_eq!(
            tools.error,
            format!(
                "{}: Error: no access",
                h.join(".claude-work/.claude.json").display()
            )
        );
    }

    #[test]
    fn a_command_that_hangs_is_stopped() {
        // Through a shell, as a wrapper would: the whole group goes.
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 30; :"]);
        let started = Instant::now();
        assert_eq!(
            run_quietly(cmd, Duration::from_millis(200)),
            Err("timed out".into())
        );
        // Not the bounded wait for the pipe: the sleep went with the shell.
        assert!(started.elapsed() < Duration::from_millis(1500));
    }

    #[test]
    fn what_a_command_leaves_running_does_not_hold_it_up() {
        // It fails at once, but a child it left behind keeps the output pipe open.
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo 'Error: oops'; sleep 30 & exit 3"]);
        let started = Instant::now();
        assert_eq!(
            run_quietly(cmd, Duration::from_secs(60)),
            Err("Error: oops".into())
        );
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
