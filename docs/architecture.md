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
├── appearance thread ─── watches the desktop's color scheme on the session bus (src/appearance.rs)
├── bus proxy ─────────── the apps' session bus, with Chathub's light or dark (src/busproxy.rs)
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
| `src/filedrag.rs` | Files dragged from the desktop onto an app: when to drop, the URI list |
| `src/textinput.rs` | `zwp_text_input_v3` and `zwp_text_input_v1` |
| `src/control.rs` | The control socket and the `--start/--stop/--state` client |
| `src/desktop.rs` | Notifications (`notify-send`) and links (`xdg-open`) |
| `src/theme.rs` | The Omarchy accent color |
| `src/appearance.rs` | The light or dark choice (System, Light, Dark) and the desktop's color scheme from the portal |
| `src/busproxy.rs` | The apps' session bus: a proxy that answers and announces the portal's color scheme as Chathub chose it, and hears the apps' desktop notifications for the inbox |
| `src/dbus.rs` | Just enough D-Bus for the two above: the wire format, authentication, fd passing, a blocking client |
| `src/i18n.rs` | The Vietnamese catalog (`i18n/vi.json`) |
| `src/status.rs` | Status lines for the services (starting, crashed, missing) |
| `src/ini.rs` | The settings file |
| `src/clitools.rs` | Settings → Zalo CLI and Slack CLI: finds and installs zalo-cli / slack-cli, their Claude Code skills and MCP servers; asks slack-cli who it is signed in as |
| `src/inbox/` | The inbox: the `Adapter` trait, one adapter per way of watching (`dbus.rs`, `zalo.rs`, `slack.rs`, the pages' notifications), history and reply through `Actions`, the feed file and `chathub --inbox` (`cli.rs`). See [inbox.md](inbox.md) |
| `src/agents.rs` | Settings → AI agents: a local WebSocket for DevTools clients, each agent's session carried over Chromium's pipe, what is refused ([agents.md](agents.md)) |
| `inject/` | Scripts added to every web page: `badge.js` (unread counts), `notify-shim.js` (notifications), `drop.js` (refuses files where the page does not take them) |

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

On each commit the client's buffer goes to a Rune `NativeSurface`. A linear
ARGB8888 dmabuf (what Telegram, Slack, Zalo and Chromium draw with the GPU)
goes as it is (`push_dmabuf`): Rune imports it on its own GPU (it keeps the
last 16 imports) and copies it there when it draws the frame. The commit
applies only once the app's GPU has finished drawing the buffer (a Smithay
blocker on its implicit fence), since Rune's Vulkan import does not wait for
it. Chathub holds the `wl_buffer` while it is the surface's current buffer and
until Rune has copied that frame, dropped it unread for a newer one, or failed
to read it. Anything else is copied here on the CPU: shm directly,
an XRGB dmabuf through a mapped read with `DMA_BUF_IOCTL_SYNC`. If Rune draws
on another GPU than the render node the apps allocate on, or fails to read a
buffer once, every buffer is copied on the CPU from then on
(`CHATHUB_DMABUF_COPY=1` forces that). Chromium attaches no implicit fence to
its buffers, so the same buffer is handed over again 50 ms after a commit
either way. Every 16 ms the thread sends the UI a `Scene`: the visible
surfaces with their positions, and the caret of the focused text field. The
CPU copy of an shm app that redraws all the time is now the main cost of a
busy app (see [performance.md](performance.md)).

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

## Light and dark

Settings → Appearance is System, Light or Dark (`appearance=` in the
settings file; `Ctrl+Shift+L` and the sidebar's button pick the opposite of
the current look). System follows the desktop: `src/appearance.rs` reads
xdg-desktop-portal's `org.freedesktop.appearance` `color-scheme` (Omarchy
sets it with its theme) and watches `SettingChanged`. The look then reaches
three places, each the way it listens:

- **Chathub's own window**: its palette.
- **Web pages**: CDP's `Emulation.setEmulatedMedia` with
  `prefers-color-scheme`, sent to each page before its first script and to
  every page on a change, so a page that follows the system (X, the test
  page) switches at once.
- **Telegram, Slack, Zalo and Chromium**: each reads the portal on its
  session bus. Chathub starts them with `DBUS_SESSION_BUS_ADDRESS` pointing
  at `$XDG_RUNTIME_DIR/chathub-rune-$USER.bus` (mode 0600, peer uid
  checked), where `src/busproxy.rs` gives every connection a connection of its
  own to the real bus and copies messages both ways untouched (file
  descriptors too), so names, notifications and portals keep working. Only
  the color scheme differs when Chathub's choice is Light or Dark: the proxy
  puts it into the portal's answers to `Read`, `ReadOne` (even when the portal
  is not running) and `ReadAll`, drops the portal's own `SettingChanged` for
  it, and on a change sends the apps a `SettingChanged` from the portal's
  unique name (GDBus and QtDBus check the sender). GNOME's key
  (`org.gnome.desktop.interface color-scheme`) gets the same treatment. Every
  call still goes to the bus and only the thread reading the bus writes
  answers to the app, so they keep the bus's order (none overtakes the reply
  to the app's `Hello`, which sd-bus requires); announcements come from one
  thread, in the order of the choices. An app that stops reading for 10 s is
  cut off. What an app opens through Chathub's `xdg-open` gets the desktop's
  bus back, so it does not lose its bus when Chathub quits.

An app follows only while its own theme is set to follow the system (Zalo's
"system" theme, Telegram's "match the system theme"). A snap cannot reach the
proxy's socket, so a snap app (and a snap Chromium) keeps the real bus and the
desktop's scheme; the web pages still follow Chathub through CDP.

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

## Files dragged from the desktop

The desktop's drag ends at Chathub's window, where Rune reads its files. The
compositor starts a drag of its own with them (`text/uri-list`, copy only), so
the app under the pointer gets an ordinary Wayland drag. An app may take a
moment to say it takes the files, and Chromium asks its page only as the drag
moves: a drop made before the answer waits for it, up to a second
(`src/filedrag.rs`). Dragging out of an app to the desktop is not carried over,
nor is dragged text.

## Control socket

`$XDG_RUNTIME_DIR/chathub-rune-$USER.control`, mode 0600, peer uid checked.
One line per connection: `start|stop|state telegram|slack|zalo` or `cdp-url`,
answered `ok[ text]` or `error text`. `chathub --start zalo` and
`chathub --cdp-url` are the client.

The inbox's feed and state sit beside it: `<socket>.inbox.jsonl` and
`<socket>.inbox.json` ([inbox.md](inbox.md)).
