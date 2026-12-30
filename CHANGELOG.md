# Changelog

## Unreleased

- Files dragged from the desktop (a file manager) drop into the chats: Telegram,
  Slack, Zalo and the web services. The drag used to end at Chathub's window.
  A file dropped where a web page does not take it does nothing, instead of
  opening in a browser window over the chat.

- Right-click a web service → **Sign in without automation**: its page opens
  in its pane in a plain Chromium, one without the DevTools pipe Chathub
  drives the services through, for sign-in pages that turn a driven browser
  away (X: "We've temporarily limited your login. Please try again later.").
  The other web services pause meanwhile, since both browsers need the same
  profile folder. **Finish signing in** (in the menu, or on a paused pane), or
  that page closing its window, starts Chathub's browser again, signed in.

## 0.5.1 (2026-12-08)

- Links in Messenger and X open in the browser again instead of in a window
  that covered the chat. Messenger's link shim (`l.messenger.com/l.php?u=…`)
  and Facebook's `flx/warn` page are seen through and the link they carry is
  opened; a popup that leaves its service goes to the browser and closes;
  facebook.com is no longer one of Messenger's hosts, so Facebook posts and
  reels shared in a chat open in the browser too.

## 0.5.0 (2026-12-07)

- The apps' GPU buffers are no longer copied on the CPU: Rune reads a linear
  ARGB8888 dmabuf (Telegram, Slack, Zalo, the web services) on its own GPU.
  With a GPU app redrawing its whole window every frame on a 2560×1440 monitor
  at 1.25×, Chathub went from about 0.9 core to under 0.05, and its memory
  from about 225 to 70 MiB ([docs/performance.md](docs/performance.md)).
  shm apps (`foot`) and XRGB buffers are still copied on the CPU, and so is
  everything when Rune draws on another GPU or cannot read a buffer;
  `CHATHUB_DMABUF_COPY=1` brings back the old copy.

- Settings → AI agents: when allowed, agent-browser and other DevTools clients
  use Messenger, WhatsApp and X in Chathub's Chromium, on a local address with
  a secret that `chathub --cdp-url` prints, for programs running as you only.
  Off by default; closing the browser or a service, new tabs, resizing,
  deleting cookies or site storage and leaving a service's site are refused
  ([docs/agents.md](docs/agents.md)). A Claude Code skill in
  `skills/chathub-web`.

- `CLAUDE.md`: work happens in the Rust app; the Qt app in `legacy/` is
  reference only.

- The `.deb` installs on Ubuntu 22.04 too: CI builds it on 22.04 (until now
  on 24.04, which asked for glibc 2.39), checks that apt can install it there,
  and attaches it to each published release with `SHA256SUMS`.

- Ubuntu without snaps: the `.deb` takes `chromium` (Debian's, or the xtradeb
  PPA's), Ubuntu's snap, or Google Chrome, and Chathub finds Google Chrome
  when there is no Chromium.

## 0.4.0 (2026-12-07)

- Inbox, step 3: Telegram through a new `telegram-cli` (TDLib, a Telegram
  session of its own with your `api_id`; [telegram-cli/README.md](telegram-cli/README.md)).
  The inbox's `telegram-cli` adapter sees every Telegram message with its chat
  id, reads a chat's last 50 messages and replies from the inbox. Without
  telegram-cli set up Telegram keeps its desktop notifications.

- Inbox, step 2: conversations, history and replies. The inbox lists one row
  per chat with its unread count; a chat shows its messages, read back from
  the service where its adapter can (the last 50), and has a reply field
  where it can send (Enter sends, Shift+Enter for a new line). Zalo through
  zalo-cli (`read`, `send`); Slack through a new `slack-cli` adapter
  (`slack-cli --json watch`, `read`, `send`) that sees every message of every
  signed-in workspace, and falls back to Slack's desktop notifications when
  slack-cli cannot watch. Adapters add history and reply with `Actions`
  ([docs/inbox.md](docs/inbox.md)).

- Inbox, step 1 (spike): new messages from every service in one list (the
  inbox button in the sidebar) and in `chathub --inbox [--watch] [--json]`.
  Each service is watched by an adapter: the pages' notifications for
  Messenger, WhatsApp and X; the desktop notifications Telegram, Slack and
  Zalo send through Chathub's bus proxy; `zalo-cli watch` for Zalo when Zalo
  runs.
  Settings → Services → Inbox turns a service off in it. Read only for now;
  [docs/inbox.md](docs/inbox.md) describes the adapters and how to add one.

## 0.3.0 (2026-12-07)

- Settings → Appearance: System, Light or Dark, and it may differ from the
  desktop. The choice reaches the web pages (`prefers-color-scheme`) and
  Telegram, Slack, Zalo and Chromium (a session bus proxy that gives them
  Chathub's color scheme), all live. System follows the desktop's portal as it
  changes. An old `lightMode=true` reads as Light.

- Settings → Zalo CLI, as in the Qt app: whether zalo-cli, its Claude Code
  skills and its MCP server are there, and buttons that install them and copy
  example commands. 0.2.0 had left it out.

- `slack-cli/`: Slack from the terminal, in Rust (it replaces the Node
  slack-cli). The old commands, plus replies, edit, delete, reactions, pins,
  mark read, file download, scheduled messages, drafts, Later, reminders,
  mentions, followed threads, status, presence, notification pause, people,
  profiles, channel management, a terminal UI and an MCP server.

- Settings → Slack CLI, beside Zalo CLI: the packages (pacman and .deb) bring
  slack-cli and its `slack` skill, and the card installs them (a link in
  `~/.local/bin`, the skill in every Claude Code config dir), adds
  `slack-cli mcp` to Claude Code, copies example commands, and shows who
  slack-cli is signed in as.

- CI builds the `.deb` on Ubuntu 24.04, checks what is in it, and keeps it for
  the release.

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
