# Chathub (Rune)

A port of Chathub from Qt Quick + Qt Wayland Compositor + Qt WebEngine to
[Rune](https://github.com/anomalyco/rune) (Rust). It lives beside the Qt app
and does not replace it yet: it has its own settings
(`~/.config/chathub-rune/settings.ini`), web profiles
(`~/.local/share/chathub-rune/web`) and single-instance id, so both can be
installed side by side.

| | Qt Chathub | This port |
|---|---|---|
| Window and UI | Qt Quick (Main.qml) | Rune (`src/ui.rs`) |
| Telegram, Slack, Zalo | Qt Wayland Compositor | Smithay compositor drawn into a Rune element (`src/comp.rs`) |
| Messenger, WhatsApp, X | Qt WebEngine | one shared Chromium, `--app` windows in the same compositor, driven over CDP on a pipe (`src/web.rs`) |
| App start/restart/hand-over | `nativehost.cpp` | `src/supervisor.rs` (same rules, same messages) |
| Services, unread, split, sleep | `services.cpp`, `settings` | `src/model.rs` (same settings keys) |

## Run

```sh
cd rune
cargo build --release
./target/release/chathub-rune            # window
./target/release/chathub-rune --hidden   # no window until launched again
./target/release/chathub-rune --state zalo   # zalo-cli's commands: --start / --stop / --state
```

It needs Chromium (`/usr/lib/chromium/chromium` is used directly, so
`chromium-flags.conf` and the user's extensions stay out). Rust comes from
`rust-toolchain.toml`.

Everything the Qt app does from the sidebar works the same way: services,
badges, split view with a draggable divider, right-click menu (reload, open
beside, sleep now, turn off), settings (on, notifications, sound, sleep when
unused, zoom per web service, do not disturb, light mode), the shortcuts
(`F1`), a tray icon, desktop notifications that open the service, links to the
system browser, downloads to `~/Downloads`, Vietnamese (`CHATHUB_LANGUAGE=vi`
or the Omarchy language) and the Omarchy accent.

### Environment

| Variable | Default | What |
|---|---|---|
| `CHATHUB_SETTINGS` | `~/.config/chathub-rune/settings.ini` | settings file |
| `CHATHUB_WEB_PROFILE` | `~/.local/share/chathub-rune/web` | Chromium user data dir (one profile per service inside) |
| `CHATHUB_DOWNLOADS` | `~/Downloads` | where downloads land |
| `CHATHUB_CHROMIUM` | `/usr/lib/chromium/chromium` | browser binary |
| `CHATHUB_WEB_FLAGS` | none | extra Chromium switches, e.g. `--disable-gpu` |
| `CHATHUB_WEB_<ID>` | the service's site | URL override (the UI tests point them at a local page) |
| `CHATHUB_APP_<ID>` | the installed app | `"program args"` for a desktop app, as in Qt Chathub |
| `CHATHUB_PROFILE_DIR` | none | separate profile per desktop app |
| `CHATHUB_WAYLAND_SOCKET` | `chathub-rune-$USER` | the compositor's socket; the control socket is `$XDG_RUNTIME_DIR/<it>.control` |
| `CHATHUB_INSTANCE_ID` | `dev.chathub.Rune` | single-instance id |
| `CHATHUB_HIBERNATE_MS` / `_CHECK_MS` | 15 min / 30 s | sleep timeout and how often it is checked |
| `CHATHUB_DESKTOP=log` | off | log notifications and links instead of showing them; no tray |
| `CHATHUB_DEBUG=1` | off | log commits, input, CDP traffic |

## Test

```sh
DBUS_SESSION_BUS_ADDRESS=disabled: cargo test        # 42 unit tests
cargo build --release
python3 -I tests/ui/run.py smoke                     # end to end, English
python3 -I tests/ui/run.py smoke --lang vi           # the same in Vietnamese
python3 -I tests/ui/run.py sleep                     # services falling asleep and waking up
```

The UI tests never touch the desktop: Rune runs headless (`--realtime
--script`), drives its real input routing offscreen and writes a screenshot
at every mark to `tests/ui/shots/<name>/`. The desktop apps are stand-ins
(private copies of `foot` and `bash` in a temp dir, so nothing can mistake
them for the user's own terminals), the web services are
`tests/ui/web/index.html` in a throwaway Chromium profile, D-Bus is disabled,
settings are throwaway. The harness then checks the log, the saved settings,
the downloaded file and that no process is left behind.

`smoke` covers: start, opening a web service, badge from `setAppBadge`, a
page notification, an external link (to the system browser), a download,
split view, dragging the divider, the context menu, open beside, a desktop
app that keeps crashing (exit code and stderr shown), settings, help, light
mode, `Ctrl+1`, typing into a desktop app, and `--state` / `--stop` /
`--start` from another process while it runs. `sleep` covers two web
services falling asleep after 3 s out of sight, waking one by clicking it,
and do not disturb.

## Memory

Chromium flags were measured in `spikes/rune-compositor/research/chromium`
(not in this branch). The defaults in `LEAN_FLAGS` cut about 20% against plain
flags: Messenger's login page went from 489 to 370 MiB PSS with
`--disable-gpu` added. The 450 MiB per service seen in spike 2 counted shared
pages more than once; PSS per extra service is 264–283 MiB on real sites.
Left out on purpose: `--single-process`, `--no-zygote`, `--no-sandbox`,
`--disable-site-isolation-trials` (unsafe or unstable), and
`--enable-low-end-device-mode`, which rasterizes in RGBA4444 and draws pages
banded and off colour.

This port, 3 web services on the local test page, natives off (PSS):
chathub-rune itself (UI and compositor) 60 MiB, Chromium 239 MiB in 10
processes, 298 MiB in all; 292 MiB with `CHATHUB_WEB_FLAGS=--disable-gpu`.

## Known gaps

From the spikes, still open:

- **Buffers are copied on the CPU.** Rune has no GPU dmabuf import, so every
  client frame is mapped and copied into a Rune image (Telegram at 2272×1552:
  about 8.5 ms a frame). Chromium has no implicit fences, so its buffers are
  copied again shortly after commit.
- **No IME.** Rune gives logical keys only; keys are mapped back to a US
  layout. Vietnamese input inside the apps and pages (fcitx5, text-input) does
  not work yet; Qt Chathub has it for Slack and Telegram.
- **No clipboard bridge** with the desktop (Qt Chathub uses `wl-copy` /
  `wl-paste --watch`), no primary selection, no xdg-activation, no
  fractional scale (apps draw at integer scale).
- Notifications from a service worker with no page open do not reach the
  shim.
- Chromium's own UI shows through: its download bubble for a moment after a
  download, the link status bubble at the bottom-left, its context menu.
- Not ported: double-click on the divider to reset it.
