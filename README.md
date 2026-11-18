# Chatdock

![Chatdock](docs/screenshot.png)

Zalo, Slack, Messenger, Discord, Telegram, WhatsApp and X in one light window, for
Omarchy. Built with C++, Qt Quick and Qt WebEngine (the system's Chromium), so
the app itself is a few hundred kilobytes and no browser is bundled.

- Each service has its own profile: you sign in once on its web page and stay
  signed in. Logins live in `~/.local/share/chatdock/QtWebEngine/<service>`.
- Desktop notifications go through mako; clicking one opens that service.
  Notifications and sound can be turned off per service, or all at once with
  do not disturb.
- Unread counts show as a red badge on the sidebar (up to 99+) and in the
  window title. They are the services' own numbers: Telegram, WhatsApp and
  Messenger report the count for their app icon, Zalo for its desktop app,
  and Slack, Discord and X put it in their titles.
- Split view shows two chats side by side: `Ctrl+\`, the split button on
  the sidebar, or Ctrl+click a service. Drag the divider to share the width
  (double-click resets it); clicking into a pane makes it the one shortcuts
  act on.
- A crashed service reloads by itself without touching the others.
- Services you rarely use can sleep after 15 minutes out of sight to free
  their memory (off by default, since a sleeping service gets no messages),
  or be turned off entirely.
- Light and dark mode, switched from the sidebar. The chats that follow the
  system's light or dark (WhatsApp, Telegram, and Slack or Discord when set to
  sync with the OS) switch along.
- Closing the window keeps the chats running in the background; launching
  Chatdock again brings it back. `Ctrl+Q` quits.
- Links outside a service open in your browser; uploads use the desktop's file
  chooser; downloads land in `~/Downloads`.

## Install

```sh
bin/install
```

Then open Chatdock from the app launcher (`Super + Space`). To start it hidden
at login, add this to `~/.config/hypr/autostart.conf`:

```
exec-once = uwsm-app -- chatdock --hidden
```

## Shortcuts

Every shortcut uses Ctrl, so typing in a chat never triggers one.

| Keys | Action |
| --- | --- |
| `Ctrl+1` … `Ctrl+9` | Open a service |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous service |
| `Ctrl+\` / Ctrl+click | Split view |
| `Ctrl+R` | Reload the service |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom in / out / reset (saved per service) |
| `Ctrl+Shift+D` | Do not disturb |
| `Ctrl+Shift+L` | Light or dark |
| `Ctrl+,` | Settings |
| `Ctrl+W` | Hide the window (chats keep running) |
| `Ctrl+Q` | Quit |
| `F1` | Show the shortcuts |

Right-click a service in the sidebar to reload it, open it beside the current
one, toggle its notifications,
sound or sleeping, put it to sleep now, or turn it off.

## Develop

```sh
bin/build    # build/chatdock
bin/test     # unit tests, offscreen
```

Settings are in `~/.config/chatdock/settings.ini`. The interface follows the
Omarchy language (`vi` is included) and accent color live.
