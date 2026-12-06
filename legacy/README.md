# Chathub, the Qt app (legacy)

![Chathub in Qt](docs/screenshot.png)

The first Chathub, written in C++ with Qt Quick, Qt Wayland Compositor and Qt
WebEngine. It was replaced by the Rune app at the root of this repository in
0.2.0 and is kept here to build, compare against and borrow from. It gets no
new features.

Same idea as the Rune app: Telegram Desktop, the Slack app and Zalo for Linux
run as Wayland clients of a small compositor inside the window, beside
Messenger, WhatsApp and X in Qt WebEngine.

## Build and run

Needs Qt 6 (`qt6-base qt6-declarative qt6-webengine qt6-wayland qt6-svg`),
`wayland-protocols`, `wl-clipboard` and `xdg-desktop-portal`.

```sh
legacy/bin/build     # legacy/build/chathub
legacy/bin/test      # unit tests, offscreen
legacy/bin/install   # builds the chathub-qt package and installs it with pacman
```

The `chathub-qt` package conflicts with the Rune `chathub` package: both
install `/usr/bin/chathub`.

`legacy/bin/sandbox` runs `legacy/build/chathub` on a hidden workspace with
throwaway data and drives it through a debug socket:

```sh
legacy/bin/sandbox start
legacy/bin/sandbox ctl eval <js>
legacy/bin/sandbox ctl grab x.png
legacy/bin/sandbox stop
```

## What differs from the Rune app

| | Qt app (here) | Rune app (root) |
| --- | --- | --- |
| Window and UI | Qt Quick (`src/Main.qml`) | Rune (`src/ui.rs`) |
| Desktop apps | Qt Wayland Compositor (`src/nativehost.cpp`) | Smithay (`src/comp.rs`) |
| Web services | Qt WebEngine, one profile per service | one shared Chromium, `--app` windows in the same compositor, driven over CDP |
| Settings | `~/.config/chathub/settings.ini` | `~/.config/chathub-rune/settings.ini` (same keys) |
| Web profiles | `~/.local/share/chathub/QtWebEngine/<service>` | `~/.local/share/chathub-rune/web` |
| Compositor socket | `chathub-$USER` | `chathub-rune-$USER` |

Known gaps of this app when it was retired: no xdg-activation, no primary
selection, no unread count for Zalo.

`spikes/nested-compositor` is the prototype the Qt app started from.
