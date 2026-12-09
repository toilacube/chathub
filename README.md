# Chathub

![Chathub showing the Slack desktop app, with unread badges for each service on the sidebar](docs/screenshot-slack.png)

![Chathub showing WhatsApp on the web](docs/screenshot-whatsapp.png)

<sub>The people, chats and messages in these screenshots are made up.</sub>

The real Telegram, Slack and Zalo desktop apps, with Messenger, WhatsApp and X
on the web, in one window. For Linux on Wayland.

## Tech stack

- **Rust**, one binary (~48 MB stripped).
- **[Rune](https://github.com/anomalyco/rune)** for the UI, drawn with Vulkan.
- **[Smithay](https://github.com/Smithay/smithay)**: Chathub is a small
  Wayland compositor inside its own window. The desktop apps run as its
  clients.
- **One shared Chromium**, driven over the DevTools protocol on a pipe. Each
  web service is an `--app` window with its own profile.

How the pieces fit: [docs/architecture.md](docs/architecture.md).

## Features

- Telegram Desktop, Slack and Zalo for Linux, with their own sign-in,
  notifications and updates. They start with Chathub, restart after a crash
  and quit with it.
- Messenger, WhatsApp and X: stay signed in; notifications go to the desktop;
  links open in your browser; downloads go to `~/Downloads`.
- Unread badges on the sidebar, in the window title and in the tray.
- Inbox: new messages from every app in one place, by conversation, and
  `chathub --inbox [--watch] [--json]` for the terminal and Claude Code.
  Zalo (zalo-cli), Slack (slack-cli) and Telegram (telegram-cli) chats show
  their history and take replies. [docs/inbox.md](docs/inbox.md).
- Split view with a draggable divider (`Ctrl+\`).
- Vietnamese and other fcitx5 input methods in every app and page
  (text-input v3, and v1 for Zalo's Electron 22).
- Clipboard shared with the desktop both ways, text and images.
- Sleep for rarely used services. Turn a service off. Do not disturb.
  Light, dark or follow the desktop, for Chathub and every chat in it (web
  pages, and Telegram, Slack and Zalo while their own theme follows the
  system), even when it differs from the desktop. Zoom per service, the
  desktop apps too (Zalo has no zoom of its own).
  English and Vietnamese UI.
- `chathub --start|--stop|--state telegram|slack|zalo` for scripts.
- [zalo-cli](#zalo-cli): Zalo from the terminal and from Claude Code, through
  the Zalo in Chathub, set up from Settings.
- [slack-cli](#slack-cli): Slack from the terminal, a terminal UI and an MCP
  server, signed in through the Slack app in Chathub.
- [telegram-cli](#telegram-cli): Telegram from the terminal through TDLib, a
  Telegram session of its own.
- [AI agents](#ai-agents): Claude Code and other agents can use Messenger,
  WhatsApp and X in Chathub through agent-browser, when you allow it.

## zalo-cli

zalo-cli reads and sends Zalo messages from the terminal or from Claude Code,
through the Zalo running in Chathub. It comes with Zalo for Linux
(zalo-linux, Zalo's official app repackaged for Linux; not published yet). When
Zalo is not running, zalo-cli starts it inside Chathub; `zalo-cli stop` stops
it there.

**Settings → Zalo CLI** shows whether zalo-cli, its Claude Code skills
(`zalo`, `zalo-history`, `zalo-send`) and its MCP server are there, and sets
them up: `zalo-cli` and `zalo-mcp` in `~/.local/bin`, the skills linked into
each Claude Code config dir in use (`~/.claude`, `$CLAUDE_CONFIG_DIR`,
`~/.claude-*`), and `claude mcp add --scope user zalo -- zalo-mcp` for each.
A skill folder of your own with the same name is left alone.

```sh
zalo-cli status                  # is Zalo running, who is logged in
zalo-cli chats                   # conversations, newest first
zalo-cli read <chat> --since 7d  # a name, any unique part, accents optional
zalo-cli send <chat> "text"      # sends as you
zalo-cli watch                   # new messages as they come
```

## AI agents

With **Settings → AI agents → Allow AI agents** on (it is off by default),
[agent-browser](https://github.com/vercel-labs/agent-browser) and other
DevTools clients can read and use Messenger, WhatsApp and X in Chathub, signed
in as you, on a private local address only your own programs get:

```sh
ab() { agent-browser --cdp "$(chathub --cdp-url)" "$@"; }
ab tab                    # Messenger, WhatsApp, X: one tab each
ab tab t2 && ab snapshot -i
```

Agents cannot close or resize a service, open tabs, sign you out or take a
service to another site. Details, the safety model and a Claude Code skill:
[docs/agents.md](docs/agents.md).

## slack-cli

[`slack-cli/`](slack-cli/README.md) is Slack from the terminal, as you, in
every workspace the Slack app is signed in to: read, search, send, reply,
edit, react, files, schedule, drafts, Later, reminders, status, channels, a
terminal UI (`slack-cli tui`) and an MCP server (`slack-cli mcp`). It uses the
Slack app's own session, so there is nothing to install in the workspace.

Chathub's packages bring slack-cli and its `slack` skill
(`/usr/lib/chathub/slack-cli`). **Settings → Slack CLI** shows whether they
and the MCP server are there and who slack-cli is signed in as, and sets them
up like the Zalo CLI card: a `~/.local/bin/slack-cli` link (unless a
slack-cli is on `PATH` already), the skill linked into each Claude Code config
dir, and `claude mcp add --scope user slack -- slack-cli mcp` for each.

```sh
slack-cli/bin/install            # from a checkout: build, ~/.local/bin/slack-cli, the skill
slack-cli unread                 # what is unread, mentions first
slack-cli read '#general' --since 1d
slack-cli reply '<message link>' 'ok, em xem'
slack-cli tui
```

## telegram-cli

[`telegram-cli/`](telegram-cli/README.md) is Telegram from the terminal, as
you, through [TDLib](https://core.telegram.org/tdlib): list chats, read one,
watch every new message, send a text. It signs in as a Telegram session of its
own (it shows under Telegram's Settings → Devices), with an `api_id` from
<https://my.telegram.org>. The inbox uses it for Telegram's history and
replies. Chathub's packages do not bring it yet:

```sh
telegram-cli/bin/build-tdlib     # TDLib's libtdjson.so into ~/.local/lib
telegram-cli/bin/install         # ~/.local/bin/telegram-cli
telegram-cli setup --api-id <id> --api-hash -
telegram-cli login
telegram-cli read me -n 10       # Saved Messages
```

## Supported

| | |
| --- | --- |
| OS | Linux, made for a **Wayland** session. Arch Linux/Omarchy and Ubuntu 24.04 are tested. Under X11 it starts (checked on i3, Ubuntu 22.04, web services only), but the clipboard is not shared with the desktop. |
| Desktop | Any Wayland compositor: built on Hyprland (Omarchy), also run under Weston. GNOME and KDE should work but are not tested yet. |
| CPU | x86_64. aarch64 is not tested. |
| GPU | Anything with Vulkan: Intel/AMD with Mesa, or `mesa-vulkan-drivers` (llvmpipe) without a GPU. NVIDIA is not tested. |
| Browser | Chromium: Arch's package, Debian's, Ubuntu's snap, or a `.deb` from the [xtradeb PPA](https://launchpad.net/~xtradeb/+archive/ubuntu/apps) on Ubuntu without snaps. Google Chrome's `.deb` also works. |
| Apps | Telegram from telegram.org, apt or snap. Slack from slack.com's `.deb` or snap. Zalo from zalo-linux. Where each is looked for: [docs/configuration.md](docs/configuration.md). |

## Tested

| Feature | Arch Linux / Omarchy<br><sub>Core Ultra 5 iGPU, 3 monitors at 1×, 1.25×, 2×</sub> | Ubuntu 24.04<br><sub>VM, no GPU (llvmpipe)</sub> |
| --- | --- | --- |
| Unit tests | ✅ | ✅ |
| Headless UI scenarios: smoke (en, vi), sleep, fit, input, ime-v1 | ✅ | ✅ (Chromium snap) |
| Settings → Zalo CLI (headless `zalo` scenario, stand-in zalo-linux and `claude`) | ✅ | not tested |
| Settings → Slack CLI (headless `slack` scenario, stand-in slack-cli and `claude`) | ✅ | not tested |
| Light/dark different from the desktop (headless `appearance` scenario; real Telegram and X switching live, headless) | ✅ | not tested |
| AI agents (headless `agents` scenario; agent-browser 0.45 on the test pages) | ✅ | not tested |
| Telegram, Slack, Zalo inside the window | ✅ daily use | ✅ Telegram and Slack snaps, first screen |
| Web services, badges, notifications, links, downloads | ✅ daily use | ✅ headless |
| Vietnamese input (fcitx5) | ✅ daily use | ✅ headless (simulated input method) |
| Clipboard with the desktop | ✅ daily use | ✅ headless (fake clipboard) |
| Running as an ordinary window | ✅ Hyprland | ✅ Weston |
| Package | ✅ `bin/install` (pacman) | ✅ `.deb` installed with apt |
| Several monitors with different scales | ✅ | not tested |

What each scenario checks: [docs/testing.md](docs/testing.md).

## Performance

Measured on the developer's desktop: Intel Core Ultra 5 250K Plus with its
integrated GPU (Arrow Lake), 62 GiB of RAM, Arch Linux (Omarchy) on
Hyprland, a 2560×1440 monitor at 1.25×, Chathub drawing at 60 fps. Three web
services and stand-ins for the desktop apps (`tests/ui/run.py perf`):

| What is on screen | Chathub CPU | Chathub memory (PSS) |
| --- | --- | --- |
| A desktop app or web service, idle | 2.5% of one core | 110 MiB |
| Split view, idle | 2.3% | 68 MiB |
| A GPU app (Telegram, Slack, Zalo, a web page) redrawing its whole window every frame | 4.3% | 70 MiB |
| A terminal (`foot`) printing non-stop, its whole window every frame | 1.2 cores | 149 MiB |

Chromium adds about 230 MiB for three light pages (real sites cost more), and
each desktop app its own usual cost. At rest a real window draws only when
something changes, so idle costs less than this. Details, other sizes and
how to rerun: [docs/performance.md](docs/performance.md).

### In daily use

The same machine with everything signed in and open: Messenger, WhatsApp and
X on their real sites, Telegram, Slack and Zalo, and the inbox's slack-cli,
telegram-cli and zalo-cli. Chathub 0.4.0 in its window on a 1920×1080
monitor, mostly at rest, sampled for 60 s after 1 h 45 min of running:

| Part | Processes | CPU (% of one core) | Memory (PSS) |
| --- | --- | --- | --- |
| Web services (one Chromium) | 16 | 8.6% | 1114 MiB |
| Zalo | 11 | 0.4% | 603 MiB |
| Telegram | 1 | 0.0% | 559 MiB |
| Slack | 8 | 0.2% | 496 MiB |
| Chathub itself | 1 | 3.5% | 203 MiB |
| Inbox CLIs | 4 | 0.0% | 88 MiB |
| **Total** | **42** | **12.7%** | **about 3 GiB** |

Nearly all of it is the services themselves, each about what it costs on its
own. Chathub's share is under a tenth of the memory. Versions after 0.4.0
stop keeping a CPU copy of the apps' GPU windows, so Chathub's own memory
drops further (at 2560×1440, about 250 → 110 MiB at rest in the `perf`
scenario).

## Install

**Ubuntu 22.04 and later**: download `chathub_<version>_amd64.deb` from
[Releases](https://github.com/toilacube/chathub/releases) (CI builds it on
Ubuntu 22.04), then

```sh
sudo apt install ./chathub_*_amd64.deb   # pulls in Chromium (snap), wl-clipboard, ...
```

Without snaps (snapd removed or held), install a `.deb` Chromium first, or
have Google Chrome installed:

```sh
sudo add-apt-repository ppa:xtradeb/apps && sudo apt install chromium
sudo apt install ./chathub_*_amd64.deb
```

To build the `.deb` yourself on Ubuntu: install the packages listed in
[docs/testing.md](docs/testing.md#ubuntu-2404) and rustup, then run `bin/deb`.
If your git config rewrites GitHub URLs to SSH and cargo cannot fetch the
`rune` git dependency, run it as `CARGO_NET_GIT_FETCH_WITH_CLI=true bin/deb`.

**Arch Linux and Omarchy**:

```sh
git clone https://github.com/toilacube/chathub && cd chathub
bin/install        # builds the package and installs it with pacman
```

**Other distributions**: install rustup, Chromium, wl-clipboard, libnotify,
xdg-utils and a Vulkan driver, then run `bin/build` and
`./target/release/chathub`.

Start at login and environment variables: [docs/configuration.md](docs/configuration.md).

## Shortcuts

| Keys | Action |
| --- | --- |
| `Ctrl+1` … `Ctrl+9`, `Ctrl+Tab` | Open a service, next service |
| `Ctrl+\` / Ctrl+click | Split view |
| `Ctrl+R`, `Ctrl+=` `Ctrl+-` `Ctrl+0` | Reload, zoom |
| `Ctrl+Shift+D`, `Ctrl+Shift+L` | Do not disturb, light/dark |
| `Ctrl+,`, `F1` | Settings, all shortcuts |
| `Ctrl+W`, `Ctrl+Q` | Hide the window (chats keep running), quit |

When a desktop app has the keyboard, Chathub keeps only `Ctrl+1` … `9`,
`Ctrl+Tab`, `Ctrl+=`, `Ctrl+-`, `Ctrl+W`, `Ctrl+Q` and `F1`. Every other key
goes to the app (`Ctrl+0` too: it is Telegram's Saved Messages; zoom back by
steps or in Settings). A zoomed desktop app gets a window that much smaller (or
larger) and Chathub draws it to fill its pane, so the app lays itself out for
the new size; its text is drawn from the app's own 2× buffers, sharp up to
about 130% on a 1.5× screen.
Right-click a service in the sidebar to reload it, open it beside the current
one, put it to sleep or turn it off.

## More

- [docs/architecture.md](docs/architecture.md),
  [docs/configuration.md](docs/configuration.md),
  [docs/testing.md](docs/testing.md),
  [docs/performance.md](docs/performance.md)
- [CONTRIBUTING.md](CONTRIBUTING.md), [CHANGELOG.md](CHANGELOG.md)
- The C++/Qt 6 app that came before 0.2.0 lives in [legacy/](legacy/README.md).
  It still builds and gets no new features.
- [MIT](LICENSE)
