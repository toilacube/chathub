# Chathub

![Chathub in split view: Telegram beside Zalo, unread badges on the sidebar](docs/screenshot.png)

<sub>From the headless UI test: the desktop apps here are stand-in terminals.</sub>

Telegram, Slack and Zalo (their real desktop apps) with Messenger, WhatsApp and
X (on the web) in one window, for Linux on Wayland. Built for
[Omarchy](https://omarchy.org), works on any Wayland desktop.

Chathub is a small Wayland compositor inside an app window. The desktop apps
run as its clients and draw into its window; the web services are Chromium
`--app` windows hosted the same way. The UI is written in Rust with
[Rune](https://github.com/anomalyco/rune), the compositor with
[Smithay](https://github.com/Smithay/smithay).

## Features

- **The official desktop apps**, with their own sign-in, settings,
  notifications and updates. Chathub starts them with it (or when you turn a
  service on), restarts one that crashes, and quits them when it quits.
  - Telegram Desktop: `~/.local/share/telegram/Telegram/Telegram` (the
    telegram.org build) or `/usr/bin/telegram-desktop`.
  - Slack: `~/.local/share/slack-desktop/slack` (slack.com's `.deb` unpacked)
    or `/usr/lib/slack/slack`.
  - Zalo: `~/.local/bin/zalo` or `/usr/bin/zalo`, from zalo-linux (Zalo's
    official app repackaged for Linux; not published yet).
  - An app already open outside Chathub stays there; Chathub says so.
- **Web services in one shared Chromium**, one profile per service: sign in
  once and stay signed in. Notifications reach the desktop and open the
  service when clicked; links go to your browser; downloads land in
  `~/Downloads`.
- **Unread counts** as a badge on the sidebar and in the window title and tray.
- **Split view**: two chats side by side (`Ctrl+\`, the sidebar button or
  Ctrl+click), with a draggable divider.
- **Typing Vietnamese** (or any input method through fcitx5) in every app and
  page: text-input v3 for Telegram, Slack and Chromium, text-input v1 for Zalo
  (Electron 22).
- **Clipboard shared with the desktop** both ways, text and images.
- **Sleep and off**: a service you rarely use can sleep after 15 minutes out
  of sight to free its memory, or be turned off.
- Light and dark mode, do not disturb, zoom per web service, the Omarchy
  accent color, an English and a Vietnamese interface.
- Closing the window keeps the chats running (tray icon); launching Chathub
  again brings it back. `Ctrl+Q` quits.
- `chathub --start|--stop|--state telegram|slack|zalo` controls the desktop
  apps of the running Chathub; zalo-cli (part of zalo-linux) uses it.

## Install

Arch Linux and Omarchy:

```sh
git clone https://github.com/toilacube/chathub
cd chathub
bin/install        # builds the chathub package and installs it with pacman
```

It needs `chromium`, `wl-clipboard`, `libnotify`, `xdg-utils` and a Vulkan
driver; `rustup` builds it with the toolchain pinned in `rust-toolchain.toml`
(pacman offers to replace Arch's `rust` package with `rustup`, which provides
the same `cargo`).

Other distributions: install Rust with rustup, Chromium, wl-clipboard,
libnotify and xdg-utils, then

```sh
bin/build                      # target/release/chathub
./target/release/chathub
```

To start it hidden at login (Hyprland), add to
`~/.config/hypr/autostart.conf`:

```
exec-once = uwsm-app -- chathub --hidden
```

## Shortcuts

Every shortcut uses Ctrl, so typing in a chat never triggers one.

| Keys | Action |
| --- | --- |
| `Ctrl+1` … `Ctrl+9` | Open a service |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous service |
| `Ctrl+\` / Ctrl+click | Split view |
| `Ctrl+R` | Reload a web service |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom a web service in / out / reset |
| `Ctrl+Shift+D` | Do not disturb |
| `Ctrl+Shift+L` | Light or dark |
| `Ctrl+,` | Settings |
| `Ctrl+W` | Hide the window (chats keep running) |
| `Ctrl+Q` | Quit |
| `F1` | Show the shortcuts |

While a desktop app has the keyboard, only `Ctrl+1` … `9`, `Ctrl+Tab`,
`Ctrl+W`, `Ctrl+Q` and `F1` stay with Chathub; every other key goes to the app.

Right-click a service in the sidebar to reload it (restart, for an app), open
it beside the current one, toggle its notifications or sleeping, put it to
sleep now, or turn it off.

## Configuration

Settings are saved in `~/.config/chathub-rune/settings.ini`, the web profiles
in `~/.local/share/chathub-rune/web` (the `-rune` names keep them apart from
the legacy Qt app's). Environment variables:

| Variable | Default | What |
| --- | --- | --- |
| `CHATHUB_SETTINGS` | `~/.config/chathub-rune/settings.ini` | settings file |
| `CHATHUB_WEB_PROFILE` | `~/.local/share/chathub-rune/web` | Chromium user data directory |
| `CHATHUB_DOWNLOADS` | `~/Downloads` | where downloads land |
| `CHATHUB_CHROMIUM` | `/usr/lib/chromium/chromium`, else `/usr/lib/chromium-browser/chromium-browser`, else `chromium` on `PATH` | browser binary (the `/usr/lib` binaries run directly, so `chromium-flags.conf` stays out) |
| `CHATHUB_WEB_FLAGS` | none | extra Chromium switches, e.g. `--disable-gpu` |
| `CHATHUB_WEB_<ID>` | the service's site | web address of `MESSENGER`, `WHATSAPP` or `X` |
| `CHATHUB_APP_<ID>` | the installed app | `"program args"` for `TELEGRAM`, `SLACK` or `ZALO` |
| `CHATHUB_PROFILE_DIR` | none | a separate profile per desktop app |
| `CHATHUB_LANGUAGE` | the Omarchy language | `en` or `vi` |
| `CHATHUB_WAYLAND_SOCKET` | `chathub-rune-$USER` | the compositor's socket; the control socket is `$XDG_RUNTIME_DIR/<it>.control` |
| `CHATHUB_INSTANCE_ID` | `dev.chathub.Rune` | single-instance id |
| `CHATHUB_RENDER_NODE` | `/dev/dri/renderD128` | GPU offered to the apps for dmabuf |
| `CHATHUB_CLIPBOARD=off` | on | no clipboard bridge with the desktop |
| `CHATHUB_WL_PASTE` / `CHATHUB_WL_COPY` | `wl-paste` / `wl-copy` | clipboard commands |
| `CHATHUB_HIBERNATE_MS` / `CHATHUB_HIBERNATE_CHECK_MS` | 15 min / 30 s | sleep timeout and how often it is checked |
| `CHATHUB_DESKTOP=log` | off | log notifications and links instead of showing them; no tray |
| `CHATHUB_DEBUG=1` | off | log commits, input, page logs and CDP traffic |

## Performance

Measured headless at 60 fps with stand-in apps and local test pages, on a
desktop Intel Core Ultra 5 with its integrated GPU, a 2048×1152 window at 1.25×
(a full 2560×1440 monitor), three web services and two desktop apps open:
Chathub itself uses
about 2.5% of one core and 270 MiB at rest, Chromium 230 MiB for all three
test pages, and a frame takes 0.3 ms of CPU (p50). At 2 fps in a 1200×800
window, closer to a window at rest, Chathub idles at 0.2–0.3%. An app redrawing
its whole window non-stop costs about 1–1.4 cores at 2560×1440 (10% at
1200×800), because client buffers are still copied on the CPU. Measurements, method and known costs:
[docs/performance.md](docs/performance.md).

## Documentation

- [docs/architecture.md](docs/architecture.md): threads, the compositor, the
  web services, input, clipboard and the control socket.
- [docs/testing.md](docs/testing.md): unit tests and the headless UI tests.
- [docs/performance.md](docs/performance.md): CPU, memory and frame times.
- [CONTRIBUTING.md](CONTRIBUTING.md) and [CHANGELOG.md](CHANGELOG.md).

## The Qt app

Chathub was a C++ / Qt 6 app (Qt Quick, Qt Wayland Compositor, Qt WebEngine)
until 0.2.0. It lives in [legacy/](legacy/README.md), still builds, and gets no
new features.

## License

[MIT](LICENSE).
