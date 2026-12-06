# Changelog

## Unreleased

- Settings → Zalo CLI, as in the Qt app: whether zalo-cli, its Claude Code
  skills and its MCP server are there, and buttons that install them and copy
  example commands. 0.2.0 had left it out.
- Settings → AI agents: when allowed, agent-browser and other DevTools clients
  use Messenger, WhatsApp and X in Chathub's Chromium, on a local address with
  a secret that `chathub --cdp-url` prints. Off by default; closing the
  browser or a service, new tabs, resizing, clearing cookies and leaving a
  service's site are refused ([docs/agents.md](docs/agents.md)). A Claude Code
  skill in `skills/chathub-web`.
- `CLAUDE.md`: work happens in the Rust app; the Qt app in `legacy/` is
  reference only.

## 0.2.0 (2026-12-06)

Chathub is now a Rust app: the UI in [Rune](https://github.com/anomalyco/rune),
the compositor in Smithay, the web services in one shared Chromium. The Qt app
moved to `legacy/`.

- What the Qt app did: the desktop apps hosted inside the window, the web
  services, badges, split view, sleep, settings, shortcuts, tray,
  notifications, links, downloads, Vietnamese interface, Omarchy accent. Not
  yet the Zalo CLI section of Settings.
- Vietnamese typing in every app and page, including Zalo (text-input v1 for
  Electron 22).
- Clipboard shared with the desktop both ways, text and images;
  `Ctrl+Shift+V` reaches the apps.
- The apps' real icons in the sidebar.
- `chathub --start|--stop|--state telegram|slack|zalo`, as the Qt app, for
  zalo-cli.
- Settings and web profiles in `~/.config/chathub-rune` and
  `~/.local/share/chathub-rune`, apart from the Qt app's.
- Ubuntu 24.04: a `.deb` (`bin/deb`), and Chromium, Telegram and Slack from
  snaps work (snaps get a `wayland-0-…` name of Chathub's display; snap
  Chromium keeps its profiles in `~/snap/chromium/common`).
- A redesigned Settings dialog: a General card and a services table.
- An app open outside Chathub moves in by itself when that copy quits.
- Apps keep their full size when the window moves to a monitor with a smaller
  scale (Telegram drew at half size).
- Headless UI tests with stand-ins for everything outside Chathub, and a
  performance scenario (`docs/testing.md`, `docs/performance.md`), passing on
  Arch Linux and Ubuntu 24.04.
- CI builds and runs the unit tests.

## 0.1.0

The Qt 6 app (now in `legacy/`): Telegram, Slack and Zalo desktop apps hosted
in a Qt Wayland Compositor, Messenger, WhatsApp and X in Qt WebEngine, split
view, unread badges, light mode, sleep, zalo-cli in Settings.
