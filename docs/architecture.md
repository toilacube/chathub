# Architecture

Chathub is one process with two main threads (the UI and the compositor),
several helper threads (among them the control socket, Chromium's launch and
DevTools pipe, the apps' output and exit, timers, clipboard reads and writes,
notifications and links), and the
processes it hosts.

```
chathub (one process)
├── UI thread ─────────── Rune: the window, sidebar, menus, settings, tray (src/main.rs, src/ui.rs)
│     ▲ Scene (surfaces to draw, IME caret)      │ Input (keys, pointer, IME text, panes, services)
│     │                                          ▼
├── compositor thread ─── Smithay Wayland server (src/comp.rs)
│     ├── Supervisor ──── starts, restarts and stops the desktop apps (src/supervisor.rs)
│     ├── web::Browser ── one Chromium, driven over CDP on a pipe (src/web.rs)
│     ├── clipboard ───── wl-paste / wl-copy on the desktop's display (src/clipboard.rs)
│     └── text-input ──── v3 and v1 for the apps' text fields (src/textinput.rs)
├── control thread ────── `chathub --start|--stop|--state|--cdp-url` socket (src/control.rs)
└── agents threads ────── AI agents' WebSocket, carried over Chromium's pipe, while allowed (src/agents.rs)

clients of the compositor (socket chathub-rune-$USER)
├── Telegram Desktop, Slack, Zalo (Electron 22)
└── Chromium: one --app window per web service, one profile each
```

## Modules

| File | What |
| --- | --- |
| `src/main.rs` | Entry point, `Hub` (the UI state), key routing, tray, notifications, the IME hook |
| `src/ui.rs` | The view: sidebar, panes, menus, settings, help, banners |
| `src/model.rs` | Services, their settings, unread counts, split, sleep (the Qt app's settings keys) |
| `src/layout.rs` | Pane rectangles and the divider |
| `src/shortcuts.rs` | Which keys belong to Chathub, over an app and over a web page |
| `src/keymap.rs` | Logical keys back to evdev keycodes on a US layout, for the clients |
| `src/comp.rs` | The compositor: surfaces, windows per service, popups, focus, frame callbacks, selection |
| `src/supervisor.rs` | The desktop apps' processes: start, crash loop detection, hand-over, quit |
| `src/apps.rs` | Where each desktop app is installed, its arguments, environment and icon |
| `src/web.rs` | The shared Chromium: profiles, CDP, page scripts, badges, notifications, downloads |
| `src/clipboard.rs` | The clipboard bridge with the desktop |
| `src/textinput.rs` | `zwp_text_input_v3` and `zwp_text_input_v1` |
| `src/control.rs` | The control socket and the `--start/--stop/--state` client |
| `src/desktop.rs` | Notifications (`notify-send`) and links (`xdg-open`) |
| `src/theme.rs` | The Omarchy accent color |
| `src/i18n.rs` | The Vietnamese catalog (`i18n/vi.json`) |
| `src/status.rs` | Status lines for the services (starting, crashed, missing) |
| `src/ini.rs` | The settings file |
| `src/zalotools.rs` | Settings → Zalo CLI: finds and installs zalo-cli, its Claude Code skills and MCP server |
| `src/agents.rs` | Settings → AI agents: a local WebSocket for DevTools clients, each agent's session carried over Chromium's pipe, what is refused ([agents.md](agents.md)) |
| `inject/` | Scripts added to every web page: `badge.js` (unread counts), `notify-shim.js` (notifications) |

## The compositor

`src/comp.rs` runs a Smithay server on its own thread with a calloop event
loop. It offers `wl_compositor`, `xdg_shell`, `wl_shm`, `linux-dmabuf`
(linear buffers on the render node), `wl_data_device`, `wl_seat`,
`wl_output` and the two text-input protocols.

Every toplevel window belongs to a service: a desktop app's windows by the
client's process, a Chromium window by the profile in its `app_id`. The windows
of the services on screen (one, or two in split view) sit in their pane; the
others are kept off screen and get no frame callbacks, so a hidden app does no
drawing work.

On each commit the client's buffer is copied into a Rune `NativeSurface` (shm
directly, dmabuf through a mapped read with `DMA_BUF_IOCTL_SYNC`). Every 16 ms
the thread sends the UI a `Scene`: the visible surfaces with their positions,
and the caret of the focused text field. Rune has no GPU import of client
buffers yet, so this copy is the main cost of a busy app (see
[performance.md](performance.md)).

Input goes the other way over a calloop channel, in points from the content
area's top-left: pointer motion and buttons, scroll, keys (as evdev keycodes,
`src/keymap.rs`), input method text, and pane or service changes.

## Desktop apps

`src/supervisor.rs` starts each enabled app with `WAYLAND_DISPLAY` set to
Chathub's socket, `PATH` led by a wrapper `xdg-open` that opens links on the
real desktop, and the app's own arguments (`src/apps.rs`). It notices a crash
loop and shows the exit code and the last lines of stderr, notices an app
already running outside Chathub and says so, and quits every app with
Chathub. `chathub --stop zalo` and friends reach it through
`src/control.rs`.

## Web services

`src/web.rs` starts one Chromium with `--remote-debugging-pipe` (no port is
open) and the lean flags in `LEAN_FLAGS`, and opens each service as an
`--app` window in its own profile. Every page is attached paused before its
first script, gets `inject/badge.js` and `inject/notify-shim.js`, and is
resumed. Console messages carry badge counts and notifications back; popups,
links that leave the service and downloads come from CDP events. A service
that sleeps or is turned off has its window closed; the browser stays up while
any service needs it.

When AI agents are allowed, `src/agents.rs` carries their DevTools sessions
over the same pipe, each in a browser session of its own, and the compositor
keeps sending frame callbacks to a hidden service an agent has a session in
(Chromium delivers mouse moves and takes screenshots only when it draws).
See [agents.md](agents.md).

### Snaps (Ubuntu)

Ubuntu's Chromium is a snap, and Telegram and Slack often are. A snap may only
connect to Wayland sockets named `$XDG_RUNTIME_DIR/wayland-<digit>…` and may
not write to hidden folders in the home folder. When the browser or an app is
a snap (its command is in `/snap/bin`), the compositor listens on a second
name of the same display, `wayland-0-<socket>`:

- Chromium gets it as a full path (the snap has an `XDG_RUNTIME_DIR` of its
  own), and its profiles default to `~/snap/chromium/common/chathub-rune-web`.
- Telegram and Slack get the name: the Slack snap's launcher looks for
  `$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY` and falls back to X11 otherwise. A copy
  is Chathub's when its `WAYLAND_DISPLAY` is either name; outside copies are
  found by the binary inside the snap
  (`/snap/telegram-desktop/<rev>/usr/bin/telegram-desktop`,
  `/snap/slack/<rev>/usr/lib/slack/slack`).

A snap starts through the setuid `snap-confine`, which clears the
parent-death signal, so a snap app outlives a Chathub that crashes (a clean
quit still stops it).

Known issue: a link that opens in a new window (`target="_blank"`) maps a blank
Chromium window for a moment before its address is known and Chathub closes it;
a click in that moment can go to that window and be lost.

## Input method

Chathub's own window takes the desktop's input method (fcitx5) through Rune's
`on_ime` whenever the app with the keyboard has a text field enabled. The
candidate window is placed at that field's caret (an invisible element with
`.ime_cursor()` at the rectangle the field reported). The preedit and
committed text go to the app over `zwp_text_input_v3` (Chromium, Slack,
Telegram) or `zwp_text_input_v1` (Zalo's Electron 22). Plain keys still reach
the app as keys.

## Clipboard

`src/clipboard.rs` runs `wl-paste --watch` on the desktop's display. A copy on
the desktop becomes the compositor's selection (its MIME types only, no data
copied); an app that pastes gets the bytes from `wl-paste --type` straight
into its pipe. A copy in an app is read once (its image if it has one, else its
text, up to 64 MiB) and handed to `wl-copy`; the echo of that copy is ignored.
If the app that copied quits, restarts or falls asleep, its copy on the desktop
becomes the compositor's selection, so the other apps can still paste it.

## Control socket

`$XDG_RUNTIME_DIR/chathub-rune-$USER.control`, mode 0600, peer uid checked.
One line per connection: `start|stop|state telegram|slack|zalo` or `cdp-url`,
answered `ok[ text]` or `error text`. `chathub --start zalo` and
`chathub --cdp-url` are the client.
