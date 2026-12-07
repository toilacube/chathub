//! The command-line tools Settings sets up for Claude Code: zalo-cli (from Zalo for Linux, through
//! the Zalo running in Chathub) and slack-cli (built with Chathub, through the Slack app's
//! session). For each: find it, its Claude Code skills and its MCP server, and install them (the
//! Qt app's ZaloTools, now for both).

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::Read;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::apps::Env;
use crate::i18n::{tr, trf};

/// Which tool a card is about.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Kind {
    #[default]
    Zalo,
    Slack,
}

impl Kind {
    /// The MCP server's name, and the prefix of the card's keys.
    pub fn id(self) -> &'static str {
        match self {
            Kind::Zalo => "zalo",
            Kind::Slack => "slack",
        }
    }

    pub fn cli(self) -> &'static str {
        match self {
            Kind::Zalo => "zalo-cli",
            Kind::Slack => "slack-cli",
        }
    }

    /// What "Copy example commands" puts on the clipboard.
    pub fn examples(self) -> &'static str {
        match self {
            Kind::Zalo => ZALO_EXAMPLES,
            Kind::Slack => SLACK_EXAMPLES,
        }
    }

    /// A link to a skill with this in its target was made by this tool's install (Chathub's,
    /// the tool's own, or an older one), so a new install may replace it.
    fn skill_marker(self) -> &'static str {
        match self {
            Kind::Zalo => "/zalo-linux/",
            Kind::Slack => "/slack-cli/",
        }
    }
}

const ZALO_EXAMPLES: &str = "\
zalo-cli status                      # is Zalo running, who is logged in
zalo-cli chats                       # conversations, newest first
zalo-cli read <chat> -n 30           # a name, any unique part, accents optional
zalo-cli read <chat> --since 7d
zalo-cli send <chat> \"text\"          # sends as you
zalo-cli send-file me ~/a.png        # \"me\" = My Documents
zalo-cli watch                       # new messages as they come
";

const SLACK_EXAMPLES: &str = "\
slack-cli status                     # which workspaces, signed in as whom
slack-cli unread                     # unread chats, mentions first
slack-cli read '#general' --since 1d # a channel, @person, \"me\" or a message link
slack-cli search 'in:#general deploy'
slack-cli send me \"text\"             # sends as you; \"me\" = your own DM
slack-cli reply '<message link>' 'ok'
slack-cli tui                        # a terminal Slack client
";

/// The wrappers put in ~/.local/bin, as zalo-linux's bin/install-user does.
const ZALO_TOOLS: [&str; 2] = ["zalo-cli", "zalo-mcp"];

#[derive(Default)]
pub struct CliTools {
    pub kind: Kind,
    env: Env,
    /// Chathub's own program, beside which its packages put slack-cli.
    exe: Option<PathBuf>,
    /// Where the tool and its skills/ come from: the Zalo for Linux install, or the slack-cli
    /// that came with Chathub.
    pub source: Option<PathBuf>,
    /// slack-cli's program in `source`, if it is built.
    pub program: Option<PathBuf>,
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
    /// Whether slack-cli is signed in, and as whom ("dsAI as hoang") or why not, once
    /// `slack-cli status` answered; None while it has not.
    pub account: Option<(bool, String)>,
}

/// The `claude mcp add` runs for the configs without the server, off the UI thread.
pub struct McpJob {
    claude: PathBuf,
    name: &'static str,
    /// The server's command line.
    command: Vec<OsString>,
    /// Each config file and the environment its run gets.
    runs: Vec<(PathBuf, Env)>,
}

/// `slack-cli status`, off the UI thread.
pub struct StatusJob {
    cli: PathBuf,
    env: Env,
}

impl CliTools {
    /// Looks nothing up yet: `refresh` does, when the settings open.
    pub fn new(kind: Kind, env: Env) -> Self {
        CliTools {
            kind,
            env,
            exe: std::env::current_exe().ok(),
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

    /// The configs without this tool's MCP server.
    fn missing_mcp_configs(&self) -> Vec<PathBuf> {
        let name = self.kind.id();
        self.claude_configs()
            .into_iter()
            .filter(|c| {
                let json = std::fs::read(c)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
                json.is_none_or(|j| j["mcpServers"].get(name).is_none())
            })
            .collect()
    }

    /// Where the tool comes from, the first that has it.
    fn find_source(&self) -> Option<PathBuf> {
        let home = self.home();
        let candidates: Vec<PathBuf> = match self.kind {
            Kind::Zalo => {
                let data = self
                    .var("XDG_DATA_HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join(".local/share"));
                vec![
                    data.join("zalo-linux/current"),
                    home.join(".local/share/zalo-linux/current"),
                    PathBuf::from("/usr/lib/zalo-linux"),
                ]
            }
            // $CHATHUB_SLACK_CLI; the packages' /usr/lib/chathub/slack-cli beside /usr/bin/chathub;
            // a checkout's slack-cli/ beside its target/<profile>/chathub.
            Kind::Slack => {
                let dir = self.exe.as_ref().and_then(|e| e.parent());
                self.var("CHATHUB_SLACK_CLI")
                    .map(PathBuf::from)
                    .into_iter()
                    .chain(dir.map(|d| d.join("../lib/chathub/slack-cli")))
                    .chain(dir.map(|d| d.join("../../slack-cli")))
                    .collect()
            }
        };
        let marker = match self.kind {
            Kind::Zalo => "clients/zalo-cli.mjs",
            Kind::Slack => "skills/slack/SKILL.md",
        };
        let found = candidates.into_iter().find(|d| d.join(marker).exists())?;
        Some(match self.kind {
            // Through zalo-linux's `current` link, so the wrappers and skills follow its updates.
            Kind::Zalo => std::path::absolute(&found).unwrap_or(found),
            // Without the /usr/bin/.. of the package's path.
            Kind::Slack => found.canonicalize().unwrap_or(found),
        })
    }

    pub fn refresh(&mut self) {
        self.source = self.find_source();
        self.program = match (self.kind, &self.source) {
            (Kind::Slack, Some(src)) => {
                [src.join("slack-cli"), src.join("target/release/slack-cli")]
                    .into_iter()
                    .find(|p| is_executable(p))
            }
            _ => None,
        };
        self.cli_path = self.find_tool(self.kind.cli());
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
        if self.cli_path.is_none() {
            self.account = None;
        }
    }

    /// Why there is nothing to install from.
    pub fn no_source(&self) -> String {
        match self.kind {
            Kind::Zalo => tr("Zalo for Linux is not installed (zalo-linux: bin/install-user)."),
            Kind::Slack => tr("slack-cli did not come with this Chathub."),
        }
    }

    /// Puts the tool in ~/.local/bin (unless on PATH already) and links the skills into Claude
    /// Code's skill folders. A skill folder of the user's own stays as it is.
    pub fn install(&mut self) {
        self.error.clear();
        let Some(source) = self.source.clone() else {
            self.error = self.no_source();
            return self.refresh();
        };
        let mut problems = Vec::new();
        let bin = self.home().join(".local/bin");
        match self.kind {
            Kind::Zalo => {
                for tool in ZALO_TOOLS {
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
            }
            // A link to the program Chathub came with, so it updates with Chathub.
            Kind::Slack if self.find_tool("slack-cli").is_none() => match &self.program {
                Some(program) => {
                    let path = bin.join("slack-cli");
                    let is_link = path
                        .symlink_metadata()
                        .is_ok_and(|m| m.file_type().is_symlink());
                    // A link that leads nowhere (an older Chathub's) goes.
                    if is_link {
                        let _ = std::fs::remove_file(&path);
                    }
                    if let Err(e) =
                        std::fs::create_dir_all(&bin).and_then(|_| symlink(program, &path))
                    {
                        problems.push(format!("{}: {e}", path.display()));
                    }
                }
                None => problems.push(trf(
                    "slack-cli is not built: run cargo build --release in %1",
                    &[&source.to_string_lossy()],
                )),
            },
            Kind::Slack => {}
        }
        let marker = self.kind.skill_marker();
        // A slack-cli of the user's own (its bin/install, a checkout) stays, and so do the skill
        // links that work: they go with that slack-cli, not with Chathub's.
        let own_cli = self.kind == Kind::Slack
            && self
                .find_tool("slack-cli")
                .is_some_and(|c| Some(identity(&c)) != self.program.as_deref().map(identity));
        for dir in self.skill_dirs() {
            let _ = std::fs::create_dir_all(&dir);
            for skill in &self.skills {
                let link = dir.join(skill);
                let is_link = link
                    .symlink_metadata()
                    .is_ok_and(|m| m.file_type().is_symlink());
                if own_cli && link.join("SKILL.md").exists() {
                    continue;
                }
                if is_link || link.exists() {
                    // Replaced: a link of ours (into an install of the tool) or one that leads
                    // nowhere.
                    let ours = is_link
                        && (!link.exists()
                            || std::fs::read_link(&link)
                                .is_ok_and(|t| t.to_string_lossy().contains(marker)));
                    if !ours {
                        if !link.join("SKILL.md").exists() {
                            problems.push(match self.kind {
                                Kind::Zalo => trf(
                                    "%1 exists and was not made by Zalo for Linux; left as it is.",
                                    &[&link.to_string_lossy()],
                                ),
                                Kind::Slack => trf(
                                    "%1 exists and was not made by slack-cli; left as it is.",
                                    &[&link.to_string_lossy()],
                                ),
                            });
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

    /// Starts adding the tool's MCP server to every Claude config without it: the job to run
    /// off the UI thread, then `mcp_done` with what it returns. None, with the reason in
    /// `error`, when it cannot.
    pub fn start_mcp(&mut self) -> Option<McpJob> {
        self.error.clear();
        let server = match self.kind {
            Kind::Zalo => self.find_tool("zalo-mcp").map(|m| vec![m.into_os_string()]),
            Kind::Slack => self
                .find_tool("slack-cli")
                .map(|c| vec![c.into_os_string(), "mcp".into()]),
        };
        let Some(command) = server else {
            self.error = trf("Install %1 first.", &[self.kind.cli()]);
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
        Some(McpJob {
            claude,
            name: self.kind.id(),
            command,
            runs,
        })
    }

    pub fn mcp_done(&mut self, errors: String) {
        self.busy = false;
        self.error = errors;
        self.refresh();
    }

    /// Asks slack-cli who it is signed in as, off the UI thread; `status_done` takes the answer.
    pub fn start_status(&self) -> Option<StatusJob> {
        (self.kind == Kind::Slack).then_some(())?;
        Some(StatusJob {
            cli: self.cli_path.clone()?,
            env: self.env.clone(),
        })
    }

    pub fn status_done(&mut self, account: (bool, String)) {
        self.account = Some(account);
    }
}

impl McpJob {
    /// One `claude mcp add` per config, one after another; the failures, a line each.
    pub fn run(self) -> String {
        let mut errors = Vec::new();
        for (config, env) in self.runs {
            let mut cmd = Command::new(&self.claude);
            cmd.args(["mcp", "add", "--scope", "user", self.name, "--"])
                .args(&self.command)
                .env_clear()
                .envs(&env);
            if let Err(why) = run_quietly(cmd, Duration::from_secs(60)) {
                errors.push(format!("{}: {why}", config.display()));
            }
        }
        errors.join("\n")
    }
}

impl StatusJob {
    /// Whether any workspace is signed in, and the signed-in ones as one line ("dsAI as hoang,
    /// X as h") or why there are none.
    pub fn run(self) -> (bool, String) {
        let mut cmd = Command::new(&self.cli);
        cmd.args(["status", "--json"]).env_clear().envs(&self.env);
        // It answers with JSON (and exits 0) signed in or not.
        match run_quietly(cmd, Duration::from_secs(30)) {
            Ok(out) => account_line(&out),
            Err(why) => (false, why),
        }
    }
}

/// What `slack-cli status --json` printed, in a line for the card. Its stderr is in `out` too:
/// the JSON is the first object with "workspaces", whatever comes before or after it.
fn account_line(out: &str) -> (bool, String) {
    let json = out.match_indices('{').find_map(|(i, _)| {
        serde_json::Deserializer::from_str(&out[i..])
            .into_iter::<serde_json::Value>()
            .next()
            .and_then(Result::ok)
            .filter(|v| v.get("workspaces").is_some())
    });
    let Some(json) = json else {
        return (false, tr("Could not read slack-cli status"));
    };
    let signed_in: Vec<String> = json["workspaces"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|w| w["ok"].as_bool() == Some(true))
        .map(|w| {
            trf(
                "%1 as %2",
                &[
                    w["workspace"].as_str().unwrap_or("?"),
                    w["user"].as_str().unwrap_or("?"),
                ],
            )
        })
        .collect();
    if signed_in.is_empty() {
        (
            false,
            tr("Not signed in: open Slack in Chathub and sign in"),
        )
    } else {
        (true, signed_in.join(", "))
    }
}

/// Runs a command that never gets input, killed if it takes longer than `limit`. What it
/// printed (stdout and stderr), or on failure the last line it printed or why it did not start.
fn run_quietly(mut cmd: Command, limit: Duration) -> Result<String, String> {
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
        Some(s) if s.success() => Ok(text),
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

    fn write_exe(path: &Path, contents: &str) {
        write(path, contents);
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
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

    /// A claude that records which config each run was for, and fails for any but the default.
    fn fake_claude(h: &Path) -> (PathBuf, PathBuf) {
        let bin = h.join("bin");
        let log = h.join("calls");
        write_exe(
            &bin.join("claude"),
            &format!(
                "#!/bin/sh\necho \"${{CLAUDE_CONFIG_DIR:-default}} $*\" >> '{}'\n\
                 [ -z \"$CLAUDE_CONFIG_DIR\" ] || {{ echo 'progress'; echo 'Error: no access' >&2; exit 1; }}\n",
                log.display()
            ),
        );
        (bin, log)
    }

    #[test]
    fn installs_zalo_cli_and_skills_beside_the_users_own() {
        let h = &tempdir("clitools");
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

        let mut tools = CliTools::new(Kind::Zalo, env(h, &h.join("empty")));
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
        let h = &tempdir("clitools");
        zalo_linux(h, &["zalo"]);
        write(&h.join(".claude-work/.claude.json"), "{}");
        let (bin, log) = fake_claude(h);
        let mut tools = CliTools::new(Kind::Zalo, env(h, &bin));
        tools.refresh();

        // Nothing to add the server with yet.
        assert!(tools.start_mcp().is_none());
        assert_eq!(tools.error, trf("Install %1 first.", &["zalo-cli"]));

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

    /// slack-cli as the packages lay it out: the program and skills/slack in one folder.
    fn slack_bundle(h: &Path, built: bool) -> PathBuf {
        let src = h.join("usr/lib/chathub/slack-cli");
        write(&src.join("skills/slack/SKILL.md"), "---\n");
        if built {
            write_exe(
                &src.join("slack-cli"),
                "#!/bin/sh\n[ \"$1 $2\" = 'status --json' ] || exit 2\n\
                 echo '{\"workspaces\": [{\"workspace\": \"dsAI\", \"user\": \"hoang\", \"ok\": true},\n\
                 {\"workspace\": \"Old\", \"user\": \"h\", \"ok\": false}]}'\n",
            );
        }
        src
    }

    #[test]
    fn installs_the_slack_cli_chathub_came_with() {
        let h = &tempdir("clitools");
        let src = slack_bundle(h, true);
        let (bin, log) = fake_claude(h);
        // An older install's skill link (into slack-cli's own install) is replaced.
        std::fs::create_dir_all(h.join(".claude/skills")).unwrap();
        symlink(
            h.join(".local/share/slack-cli/skills/slack"),
            h.join(".claude/skills/slack"),
        )
        .unwrap();
        let mut e = env(h, &bin);
        e.insert("CHATHUB_SLACK_CLI".into(), src.to_string_lossy().into());
        let mut tools = CliTools::new(Kind::Slack, e);
        tools.refresh();
        assert_eq!(tools.source.as_deref(), Some(src.as_path()));
        assert_eq!(tools.program, Some(src.join("slack-cli")));
        assert_eq!(tools.skills, ["slack"]);
        assert!(tools.cli_path.is_none());
        assert!(tools.start_status().is_none());

        tools.install();
        assert_eq!(tools.error, "");
        assert_eq!(tools.cli_path, Some(h.join(".local/bin/slack-cli")));
        let target = |p: &str| std::fs::read_link(h.join(p)).ok();
        assert_eq!(target(".local/bin/slack-cli"), Some(src.join("slack-cli")));
        assert_eq!(
            target(".claude/skills/slack"),
            Some(src.join("skills/slack"))
        );
        assert!(tools.skills_installed);

        let job = tools.start_mcp().expect("a job");
        tools.mcp_done(job.run());
        let calls = std::fs::read_to_string(&log).unwrap();
        assert!(
            calls.contains(&format!(
                "default mcp add --scope user slack -- {} mcp",
                h.join(".local/bin/slack-cli").display()
            )),
            "{calls}"
        );

        // Who slack-cli is signed in as: the workspaces that work.
        let account = tools.start_status().expect("a status job").run();
        tools.status_done(account);
        assert_eq!(
            tools.account,
            Some((true, trf("%1 as %2", &["dsAI", "hoang"])))
        );
    }

    #[test]
    fn a_slack_cli_on_path_stays_and_an_unbuilt_one_says_so() {
        let h = &tempdir("clitools");
        let src = slack_bundle(h, false);
        let mut e = env(h, &h.join("empty"));
        e.insert("CHATHUB_SLACK_CLI".into(), src.to_string_lossy().into());
        let mut tools = CliTools::new(Kind::Slack, e.clone());
        tools.refresh();
        assert!(tools.program.is_none());
        tools.install();
        assert!(tools.error.contains("cargo build"), "{}", tools.error);
        // The skills are linked all the same.
        assert!(tools.skills_installed);

        // The user's own slack-cli (bin/install) is left as it is.
        write_exe(&h.join("mine/slack-cli"), "#!/bin/sh\n");
        e.insert("PATH".into(), h.join("mine").to_string_lossy().into());
        let mut tools = CliTools::new(Kind::Slack, e);
        tools.refresh();
        tools.install();
        assert_eq!(tools.cli_path, Some(h.join("mine/slack-cli")));
        assert!(!h.join(".local/bin/slack-cli").exists());
    }

    #[test]
    fn account_lines() {
        assert_eq!(
            account_line("warning\n{\"workspaces\": []}"),
            (
                false,
                tr("Not signed in: open Slack in Chathub and sign in")
            )
        );
        assert_eq!(
            account_line("oops } {"),
            (false, tr("Could not read slack-cli status"))
        );
        // A warning on stderr with braces of its own, before and after the JSON.
        assert_eq!(
            account_line(
                "note {x}\n{\"workspaces\": [{\"workspace\": \"A\", \"user\": \"b\", \"ok\": true}]}\nwarn: {y}\n"
            ),
            (true, trf("%1 as %2", &["A", "b"]))
        );
    }

    #[test]
    fn zalo_installs_through_the_current_link() {
        // zalo-linux keeps each version in versions/ and points current at the one in use.
        let h = &tempdir("clitools");
        let share = h.join(".local/share/zalo-linux");
        let version = share.join("versions/1");
        write(&version.join("clients/zalo-cli.mjs"), "");
        write(&version.join("skills/zalo/SKILL.md"), "---\n");
        symlink("versions/1", share.join("current")).unwrap();
        let mut tools = CliTools::new(Kind::Zalo, env(h, &h.join("empty")));
        tools.refresh();
        tools.install();
        let current = share.join("current");
        assert_eq!(tools.source.as_deref(), Some(current.as_path()));
        assert_eq!(
            std::fs::read_link(h.join(".claude/skills/zalo")).ok(),
            Some(current.join("skills/zalo"))
        );
        let wrapper = std::fs::read_to_string(h.join(".local/bin/zalo-cli")).unwrap();
        assert!(wrapper.contains("zalo-linux/current'"), "{wrapper}");
    }

    #[test]
    fn the_users_own_slack_cli_keeps_its_skill() {
        // slack-cli's bin/install: its program in ~/.local/bin and its skill linked.
        let h = &tempdir("clitools");
        let src = slack_bundle(h, true);
        write_exe(&h.join(".local/bin/slack-cli"), "#!/bin/sh\n");
        let own = h.join(".local/share/slack-cli/skills/slack");
        write(&own.join("SKILL.md"), "---\n");
        std::fs::create_dir_all(h.join(".claude/skills")).unwrap();
        symlink(&own, h.join(".claude/skills/slack")).unwrap();
        let mut e = env(h, &h.join("empty"));
        e.insert("CHATHUB_SLACK_CLI".into(), src.to_string_lossy().into());
        let mut tools = CliTools::new(Kind::Slack, e);
        tools.refresh();
        tools.install();
        assert_eq!(tools.error, "");
        assert_eq!(
            std::fs::read_link(h.join(".claude/skills/slack")).ok(),
            Some(own)
        );
        assert!(!h.join(".local/bin/slack-cli").is_symlink());
        assert!(tools.skills_installed);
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
