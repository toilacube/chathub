# Chathub

![Chathub](docs/screenshot.png)

Telegram, Slack and Zalo (their real desktop apps) with Messenger, WhatsApp and
X (on the web) in one window, for Omarchy. A sibling of Chatdock, which keeps
every service on the web.

Chathub is a small Wayland compositor (Qt Wayland Compositor): Telegram
Desktop, the Slack app and Zalo for Linux run as its clients and draw into its
window, beside the web chats in Qt WebEngine.

- The desktop apps are the official ones, with their own sign-in, settings,
  notifications and updates. Chathub starts them when it starts (or
  when you turn a service on), restarts one that crashes, and quits them when
  it quits. Menus, dialogs, links (to your browser) and the clipboard work as
  on the desktop, and so does typing Vietnamese (fcitx5) in Telegram and Slack.
  - Telegram Desktop: `~/.local/share/telegram/Telegram/Telegram` (telegram.org
    build) or `telegram-desktop`.
  - Slack: `~/.local/share/slack-desktop/slack` (slack.com's .deb unpacked) or
    `slack-desktop`.
  - Zalo: `~/.local/bin/zalo` from zalo-linux. Zalo runs once: stop zalo-cli's
    background server (`zalo-cli stop`) before opening it in Chathub.
  - An app already open outside Chathub stays there; Chathub says so. Quit it
    there and press Start.
- The web services have their own profiles: you sign in once on their page
  and stay signed in (`~/.local/share/chathub/QtWebEngine/<service>`).
  Notifications go through mako; clicking one opens that service.
- Unread counts show as a red badge on the sidebar (up to 99+) and in the
  window title: Telegram and Slack put them in their window titles, the web
  services report theirs.
- Split view shows two chats side by side: `Ctrl+\`, the split button on
  the sidebar, or Ctrl+click a service. Drag the divider to share the width
  (double-click resets it); clicking into a pane makes it the one shortcuts
  act on.
- A crashed service reloads by itself without touching the others.
- Services you rarely use can sleep after 15 minutes out of sight to free
  their memory (off by default, since a sleeping service gets no messages),
  or be turned off entirely.
- Light and dark mode, switched from the sidebar, for Chathub and the web
  chats; the desktop apps have their own setting.
- Closing the window keeps the chats running in the background; launching
  Chathub again brings it back. `Ctrl+Q` quits.
- Links outside a service open in your browser; uploads use the desktop's file
  chooser; downloads land in `~/Downloads`.

## Install

```sh
bin/install
```

Then open Chathub from the app launcher (`Super + Space`). To start it hidden
at login, add this to `~/.config/hypr/autostart.conf`:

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
| `Ctrl+R` | Reload a web service (in an app, the app's own key) |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom a web service in / out / reset (saved per service) |
| `Ctrl+Shift+D` | Do not disturb |
| `Ctrl+Shift+L` | Light or dark |
| `Ctrl+,` | Settings |
| `Ctrl+W` | Hide the window (chats keep running) |
| `Ctrl+Q` | Quit |
| `F1` | Show the shortcuts |

Right-click a service in the sidebar to reload it (restart, for an app), open
it beside the current one, toggle its notifications, sound (web services) or
sleeping, put it to sleep now, or turn it off. A sleeping or turned-off app is
quit and starts again when you open it.

## Develop

```sh
bin/build    # build/chathub
bin/test     # unit tests, offscreen
bin/sandbox start            # run build/chathub on a hidden workspace with
bin/sandbox ctl eval <js>    # throwaway data (apps logged out); drive it
bin/sandbox ctl grab x.png   # through a debug socket, without focus
bin/sandbox stop             # quit and delete the throwaway data
```

How the apps are hosted (src/nativehost.cpp, src/NativeView.qml, Main.qml):

- The compositor listens on `chathub-$USER` and starts each app with
  `WAYLAND_DISPLAY` set to it; `CHATHUB_APP_<ID>="program args"` replaces an
  app's command, `CHATHUB_PROFILE_DIR` gives every app a separate profile.
- Clients hand their GPU buffers over linux-dmabuf
  (`QT_WAYLAND_HARDWARE_INTEGRATION=linux-dmabuf-v1`, `QSG_RENDER_LOOP=basic`).
  The window's scale is rounded up (`QT_SCALE_FACTOR_ROUNDING_POLICY=Ceil`) to
  match the integer scale the apps draw at.
- Slack types through text-input v3 (`--enable-wayland-ime
  --wayland-text-input-version=3`); Telegram talks to fcitx5 itself. Keyboard
  focus goes to an app only while Chathub's window is active.
- The clipboard is bridged with `wl-copy` / `wl-paste --watch`; xdg-open is
  wrapped so links open on the desktop.
- Not there yet: xdg-activation (a notification click raises the app inside
  Chathub only if Chathub is already in front), primary selection, Zalo's
  unread count, and typing Vietnamese in Zalo (Electron 22 wants text-input
  v1, which Qt does not offer) is untested.
- `spikes/nested-compositor` is the prototype this started from.

Settings are in `~/.config/chathub/settings.ini`. The interface follows the
Omarchy language (`vi` is included) and accent color live.
