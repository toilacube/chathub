# Changelog

## 0.2.0 (unreleased)

Chathub is now a Rust app: the UI in [Rune](https://github.com/anomalyco/rune),
the compositor in Smithay, the web services in one shared Chromium. The Qt app
moved to `legacy/`.

- Everything the Qt app did: the desktop apps hosted inside the window, the
  web services, badges, split view, sleep, settings, shortcuts, tray,
  notifications, links, downloads, Vietnamese interface, Omarchy accent.
- Vietnamese typing in every app and page, including Zalo (text-input v1 for
  Electron 22).
- Clipboard shared with the desktop both ways, text and images;
  `Ctrl+Shift+V` reaches the apps.
- The apps' real icons in the sidebar.
- `chathub --start|--stop|--state telegram|slack|zalo`, as the Qt app, for
  zalo-cli.
- Settings and web profiles in `~/.config/chathub-rune` and
  `~/.local/share/chathub-rune`, apart from the Qt app's.
- Headless UI tests with stand-ins for everything outside Chathub, and a
  performance scenario (`docs/testing.md`, `docs/performance.md`).
- CI builds and runs the unit tests.

## 0.1.0

The Qt 6 app (now in `legacy/`): Telegram, Slack and Zalo desktop apps hosted
in a Qt Wayland Compositor, Messenger, WhatsApp and X in Qt WebEngine, split
view, unread badges, light mode, sleep, zalo-cli in Settings.
