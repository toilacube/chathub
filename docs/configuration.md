# Configuration

Settings are saved in `~/.config/chathub-rune/settings.ini`, the web profiles
in `~/.local/share/chathub-rune/web` (with snap Chromium:
`~/snap/chromium/common/chathub-rune-web`). The `-rune` names keep them apart
from the legacy Qt app's.

## Environment variables

| Variable | Default | What |
| --- | --- | --- |
| `CHATHUB_SETTINGS` | `~/.config/chathub-rune/settings.ini` | settings file |
| `CHATHUB_WEB_PROFILE` | see above | Chromium user data directory |
| `CHATHUB_DOWNLOADS` | `~/Downloads` | where downloads land |
| `CHATHUB_CHROMIUM` | `/usr/lib/chromium/chromium`, else `/usr/lib/chromium-browser/chromium-browser`, else `/snap/bin/chromium`, else Google Chrome's `/opt/google/chrome/google-chrome`, else `chromium` on `PATH` | browser binary (the `/usr/lib` binaries run directly, so `chromium-flags.conf` stays out) |
| `CHATHUB_WEB_FLAGS` | none | extra Chromium switches, e.g. `--disable-gpu` |
| `CHATHUB_WEB_<ID>` | the service's site | web address of `MESSENGER`, `WHATSAPP` or `X` |
| `CHATHUB_APP_<ID>` | the installed app | `"program args"` for `TELEGRAM`, `SLACK` or `ZALO` |
| `CHATHUB_PROFILE_DIR` | none | a separate profile per desktop app |
| `CHATHUB_LANGUAGE` | the Omarchy language | `en` or `vi` |
| `CHATHUB_WAYLAND_SOCKET` | `chathub-rune-$USER` | the compositor's socket; the control socket is `$XDG_RUNTIME_DIR/<it>.control`, the apps' session bus `$XDG_RUNTIME_DIR/<it>.bus`; snaps get `wayland-0-<it>` |
| `CHATHUB_INSTANCE_ID` | `dev.chathub.Rune` | single-instance id |
| `CHATHUB_RENDER_NODE` | `/dev/dri/renderD128` | GPU offered to the apps for dmabuf |
| `CHATHUB_DMABUF_COPY=1` | off | copy the apps' GPU buffers on the CPU, as 0.4 and earlier did, instead of letting Rune read them on its GPU |
| `CHATHUB_CLIPBOARD=off` | on | no clipboard bridge with the desktop |
| `CHATHUB_WL_PASTE` / `CHATHUB_WL_COPY` | `wl-paste` / `wl-copy` | clipboard commands |
| `CHATHUB_SLACK_CLI` | `/usr/lib/chathub/slack-cli` beside `/usr/bin/chathub` (the packages), else `slack-cli/` in a checkout | folder with the `slack-cli` program (or its `target/release/slack-cli`) and `skills/slack`, which Settings → Slack CLI installs |
| `CHATHUB_HIBERNATE_MS` / `CHATHUB_HIBERNATE_CHECK_MS` | 15 min / 30 s | sleep timeout and how often it is checked |
| `CHATHUB_DESKTOP=log` | off | log notifications and links instead of showing them; no tray |
| `CHATHUB_DEBUG=1` | off | log commits, input, page logs and CDP traffic |
| `CHATHUB_INBOX=web` | all adapters | the inbox watches only the pages' notifications: not the apps' desktop notifications, not zalo-cli, slack-cli or telegram-cli ([inbox.md](inbox.md)) |
| `CHATHUB_ZALO_CLI` | `zalo-cli` on `PATH` or in `~/.local/bin` | the zalo-cli the inbox runs (a stand-in in tests) |
| `CHATHUB_SLACK_CLI_BIN` | `slack-cli` on `PATH` or in `~/.local/bin` | the slack-cli the inbox runs (a stand-in in tests). Not `CHATHUB_SLACK_CLI`, which is the folder Settings → Slack CLI installs from |
| `CHATHUB_TELEGRAM_CLI_BIN` | `telegram-cli` on `PATH` or in `~/.local/bin` | the telegram-cli the inbox runs (a stand-in in tests) |

## AI agents

`agentAccess=true` in `settings.ini` (Settings → AI agents) opens the agents'
address when Chathub starts; `chathub --cdp-url` prints it. Off by default.
See [agents.md](agents.md).

## Where the desktop apps are found

| App | Looked for, in order |
| --- | --- |
| Telegram Desktop | `~/.local/share/telegram/Telegram/Telegram` (telegram.org's build), `/usr/bin/telegram-desktop`, `/snap/bin/telegram-desktop` |
| Slack | `~/.local/share/slack-desktop/slack` (slack.com's `.deb` unpacked), `/usr/lib/slack/slack`, `/snap/bin/slack` |
| Zalo | `~/.local/bin/zalo`, `/usr/bin/zalo` (zalo-linux: Zalo's official app repackaged for Linux, not published yet) |

An app already open outside Chathub stays there; Chathub says so and takes it
over when asked, or when that copy quits.

## Start at login

Hyprland (`~/.config/hypr/autostart.conf`):

```
exec-once = uwsm-app -- chathub --hidden
```

GNOME and others: a desktop entry in `~/.config/autostart` with
`Exec=chathub --hidden`.
